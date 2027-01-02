//! The answer of the user to a blocked task, in the two steps that Hermes has for it: a comment on the card, and then back
//! to the workers. Hermes starts a new one, which reads the comments. Each step looks at the task first, so a comment that
//! may have arrived isn't sent twice, and a task that runs again isn't taken away from its worker.

use super::{Details, State};
use crate::{
    api::{Request, escape},
    ids::{ChatId, KanbanId},
    routines::calls::{Answer, refusal},
    transcript::{list, string},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::http::Method;

const UNREADABLE: &str = "Hermes said something about this task that this app can't read.";
const MAY_BE_THERE: &str =
    "Hermes may not have your answer. Before it is sent again, the app looks for it at the task.";

/// Where a task is.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub id: KanbanId,
    /// What Hermes calls its board.
    pub board: String,
}

/// An answer that may have arrived.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unsure {
    text: String,
    /// The last comment that was there before.
    after: i64,
}

/// How it went to hand the answer over.
#[derive(Debug, PartialEq)]
pub enum Commented {
    /// Hermes has it.
    Done,
    /// It surely has no new one.
    Refused(String),
    Unsure(Unsure, String),
    /// Nobody would read it any more.
    TooLate(Box<Details>),
}

/// How it went to give the task back to the workers.
#[derive(Debug, PartialEq)]
pub enum Unblocked {
    Done,
    Refused(String),
}

impl Unsure {
    /// Before an answer goes out to this task, as the app knows it. The app can end before Hermes says something.
    pub fn new(text: &str, task: &Details) -> Self {
        let after = task.comments.iter().filter_map(|it| it.id).max().unwrap_or(0);
        Self { text: text.trim().to_owned(), after }
    }
}

impl Place {
    fn request(&self, method: Method, more: &str, body: Option<Value>) -> Request {
        let path = format!("/api/plugins/kanban/tasks/{}{more}", escape(&self.id));
        // Without a name, Hermes takes the board that is in use.
        let board =
            if self.board.is_empty() { String::new() } else { format!("?board={}", escape(&self.board)) };
        Request { method, path: path + &board, body, patience: None }
    }
}

/// Reads the task as it is now.
pub fn read(place: &Place, send: &mut impl FnMut(Request) -> Answer) -> Result<Details, String> {
    match send(place.request(Method::GET, "", None)) {
        Answer::Said(200, answer) => Details::parse(&answer, &place.id).ok_or_else(|| UNREADABLE.into()),
        Answer::Said(status, answer) => Err(refusal(status, &answer)),
        Answer::Lost { why, .. } => Err(why),
    }
}

/// The names of all boards, and first the one in use.
fn boards(answer: &Value) -> Vec<String> {
    let current = string(answer, "current");
    let names = list(&answer["boards"]).map(|board| string(board, "slug")).filter(|it| !it.is_empty());
    let mut names = names.map(str::to_owned).collect::<Vec<_>>();
    names.sort_by_key(|name| name != current);
    names
}

fn boards_request() -> Request {
    Request { method: Method::GET, path: "/api/plugins/kanban/boards".into(), body: None, patience: None }
}

/// Finds the task that one of these `chats` worked on. Nothing in a chat says on which board that is, and the first message
/// can be about anything, so only the task itself proves it.
pub fn find(
    id: &KanbanId,
    chats: &[ChatId],
    mut send: impl FnMut(Request) -> Answer,
) -> Option<(Place, Details)> {
    let Answer::Said(200, answer) = send(boards_request()) else { return None };
    let chats = chats.iter().collect::<Vec<_>>();
    boards(&answer).into_iter().find_map(|board| {
        let place = Place { id: id.clone(), board };
        let task = read(&place, &mut send).ok()?;
        task.has_had(&chats).then_some((place, task))
    })
}

/// Whether something else between here and Hermes answered, and Hermes may still do what it was told.
fn is_unclear(answer: &Answer) -> bool {
    matches!(answer, Answer::Said(502 | 504, _) | Answer::Lost { may_have_arrived: true, .. })
}

fn why(answer: Answer) -> String {
    match answer {
        Answer::Said(status, answer) => refusal(status, &answer),
        Answer::Lost { why, .. } => why,
    }
}

/// Whether these words are among the comments that came after this one. Hermes keeps them without the spaces around.
fn has_comment(task: &Details, text: &str, after: i64) -> bool {
    task.comments.iter().any(|it| it.id.is_some_and(|id| id > after) && it.text == text.trim())
}

/// Hands the answer over as a comment. `before` is an earlier try of which nobody knows whether it arrived.
pub fn comment(
    place: &Place,
    text: &str,
    before: Option<&Unsure>,
    mut send: impl FnMut(Request) -> Answer,
) -> Commented {
    let text = text.trim();
    if text.is_empty() {
        return Commented::Refused("There is nothing to send.".into());
    }
    let same = before.filter(|it| it.text == text);
    let again = |why: String| match before {
        Some(before) => Commented::Unsure(before.clone(), why),
        None => Commented::Refused(why),
    };
    let task = match read(place, &mut send) {
        Ok(task) => task,
        Err(why) => return again(why),
    };
    if same.is_some_and(|it| has_comment(&task, text, it.after)) {
        return Commented::Done;
    }
    if !matches!(task.state, Some(State::Waiting | State::Working)) && !task.is_blocked {
        return Commented::TooLate(Box::new(task));
    }
    // An earlier one can still be on its way, and counts from where it began.
    let unsure = same.cloned().unwrap_or_else(|| Unsure::new(text, &task));
    match send(place.request(Method::POST, "/comments", Some(json!({"body": text})))) {
        Answer::Said(200..300, _) => Commented::Done,
        answer if is_unclear(&answer) => match read(place, &mut send) {
            Ok(task) if has_comment(&task, text, unsure.after) => Commented::Done,
            _ => Commented::Unsure(unsure, format!("{} {MAY_BE_THERE}", why(answer))),
        },
        answer => match same {
            Some(_) => Commented::Unsure(unsure, why(answer)),
            None => Commented::Refused(why(answer)),
        },
    }
}

/// Gives the task back to the workers, if it still waits for the user. Hermes would take one that runs away from its
/// worker.
pub fn unblock(place: &Place, mut send: impl FnMut(Request) -> Answer) -> Unblocked {
    match read(place, &mut send) {
        Ok(task) if !task.is_blocked => return Unblocked::Done,
        Ok(_) => {}
        Err(why) => return Unblocked::Refused(why),
    }
    let answer = send(place.request(Method::PATCH, "", Some(json!({"status": "ready"}))));
    if matches!(answer, Answer::Said(200..300, _)) {
        return Unblocked::Done;
    }
    // It may have worked, or somebody else did it meanwhile.
    match read(place, &mut send) {
        Ok(task) if !task.is_blocked => Unblocked::Done,
        _ => Unblocked::Refused(why(answer)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kanban::tests::answer as task;

    /// A Hermes with one task. Of each change it does what `fate` says.
    struct Fake {
        status: &'static str,
        /// Why it was blocked, and how often for that.
        block: (&'static str, i64),
        comments: Vec<Value>,
        fates: Vec<Fate>,
        sent: Vec<String>,
    }

    #[derive(Clone, Copy)]
    enum Fate {
        Well,
        Refuse(u16),
        /// It does it, and the answer gets lost.
        LoseAnswer,
        /// It never gets it.
        LoseAll,
        /// No connection at all.
        Offline,
    }

    impl Fake {
        fn new(fates: &[Fate]) -> Self {
            let comments = vec![json!({"id": 4, "author": "home", "body": "Clay, please."})];
            let fates = fates.iter().rev().copied().collect();
            Self { status: "blocked", block: ("", 0), comments, fates, sent: Vec::new() }
        }

        fn send(&mut self, request: Request) -> Answer {
            assert!(request.path.ends_with("?board=shed%20%26%20co"), "{}", request.path);
            let fate = self.fates.pop().unwrap_or(Fate::Well);
            let lost =
                |may_have_arrived| Answer::Lost { may_have_arrived, why: "Can't reach Hermes.".into() };
            match fate {
                Fate::Offline => return lost(false),
                Fate::LoseAll => return lost(true),
                Fate::Refuse(status) => {
                    return Answer::Said(status, json!({"detail": "blocked by “Measure it”"}));
                }
                Fate::Well | Fate::LoseAnswer => {}
            }
            let body = request.body.unwrap_or_default();
            if request.method == Method::GET {
                let mut answer = task(self.status);
                answer["comments"] = self.comments.clone().into();
                let (kind, times) = self.block;
                answer["task"]["block_kind"] = Some(kind).filter(|it| !it.is_empty()).into();
                answer["task"]["block_recurrences"] = times.into();
                return Answer::Said(200, answer);
            }
            self.sent.push(format!("{} {body}", request.method));
            if request.method == Method::POST {
                let id = self.comments.len() + 4;
                self.comments.push(json!({"id": id, "author": "home", "body": body["body"]}));
            } else {
                self.status = "ready";
            }
            match fate {
                Fate::LoseAnswer => lost(true),
                _ => Answer::Said(200, json!({"ok": true})),
            }
        }

        fn texts(&self) -> Vec<&str> {
            self.comments.iter().map(|it| string(it, "body")).collect()
        }
    }

    fn place() -> Place {
        Place { id: "t_1a2b3c4d".into(), board: "shed & co".into() }
    }

    fn say(hermes: &mut Fake, text: &str, before: Option<&Unsure>) -> Commented {
        comment(&place(), text, before, |request| hermes.send(request))
    }

    #[test]
    fn an_answer_is_a_comment_and_then_unblocks() {
        let mut hermes = Fake::new(&[]);
        assert_eq!(say(&mut hermes, " Slate.\nAnd hurry. ", None), Commented::Done);
        assert_eq!(unblock(&place(), |it| hermes.send(it)), Unblocked::Done);
        assert_eq!(hermes.sent, [r#"POST {"body":"Slate.\nAnd hurry."}"#, r#"PATCH {"status":"ready"}"#]);
    }

    /// Hermes puts a task that is blocked for the same reason again into triage, and it still waits for the user.
    #[test]
    fn a_task_that_was_blocked_twice_is_answered_too() {
        for block in [("needs_input", 2), ("capability", 2), ("", 2)] {
            let mut hermes = Fake::new(&[]);
            (hermes.status, hermes.block) = ("triage", block);
            assert_eq!(say(&mut hermes, "Slate.", None), Commented::Done, "{block:?}");
            assert_eq!(unblock(&place(), |it| hermes.send(it)), Unblocked::Done);
            assert_eq!(hermes.sent, [r#"POST {"body":"Slate."}"#, r#"PATCH {"status":"ready"}"#]);
            // The kind stays, and doesn't block it once more.
            assert_eq!(unblock(&place(), |it| hermes.send(it)), Unblocked::Done);
            assert_eq!(hermes.sent.len(), 2);
        }
        let mut hermes = Fake::new(&[]);
        (hermes.status, hermes.block) = ("triage", ("dependency", 1));
        assert!(matches!(say(&mut hermes, "Slate.", None), Commented::TooLate(_)), "nobody asked");
    }

    #[test]
    fn nothing_goes_out_without_words_or_for_a_task_that_is_over() {
        let mut hermes = Fake::new(&[]);
        assert!(matches!(say(&mut hermes, " \n ", None), Commented::Refused(_)));
        for status in ["done", "archived", "triage", "review", "something new"] {
            hermes.status = status;
            assert!(matches!(say(&mut hermes, "Slate.", None), Commented::TooLate(_)), "{status}");
        }
        assert!(hermes.sent.is_empty());
    }

    #[test]
    fn a_refused_comment_says_why_and_nothing_else_happens() {
        for fates in [&[Fate::Well, Fate::Refuse(500)][..], &[Fate::Refuse(404)], &[Fate::Offline]] {
            let mut hermes = Fake::new(fates);
            let Commented::Refused(why) = say(&mut hermes, "Slate.", None) else { panic!() };
            assert!(!why.is_empty());
            assert!(hermes.sent.is_empty());
        }
    }

    #[test]
    fn a_lost_answer_about_a_comment_sends_none_twice() {
        // The app finds it at once.
        let mut hermes = Fake::new(&[Fate::Well, Fate::LoseAnswer]);
        assert_eq!(say(&mut hermes, "Slate.", None), Commented::Done);
        // It can't look, and the next click finds it.
        let mut hermes = Fake::new(&[Fate::Well, Fate::LoseAnswer, Fate::Offline, Fate::Offline]);
        let Commented::Unsure(before, why) = say(&mut hermes, "Slate.", None) else { panic!() };
        assert!(why.contains("may not have your answer"));
        // Still no connection, so it stays unsure.
        let Commented::Unsure(before, _) = say(&mut hermes, "Slate.", Some(&before)) else { panic!() };
        assert_eq!(say(&mut hermes, "Slate. ", Some(&before)), Commented::Done);
        assert_eq!(hermes.texts(), ["Clay, please.", "Slate."]);
    }

    #[test]
    fn a_comment_that_got_lost_goes_out_with_the_next_click() {
        let mut hermes = Fake::new(&[Fate::Well, Fate::LoseAll]);
        let Commented::Unsure(before, _) = say(&mut hermes, "Slate.", None) else { panic!() };
        assert_eq!(hermes.texts(), ["Clay, please."]);
        assert_eq!(say(&mut hermes, "Slate.", Some(&before)), Commented::Done);
        assert_eq!(hermes.texts(), ["Clay, please.", "Slate."]);
    }

    #[test]
    fn the_same_words_from_before_are_another_comment() {
        let mut hermes = Fake::new(&[Fate::Well, Fate::LoseAll]);
        let said = say(&mut hermes, "Clay, please.", None);
        assert!(matches!(said, Commented::Unsure(..)), "the old one isn't the answer");
    }

    #[test]
    fn a_task_that_goes_on_already_is_not_taken_back() {
        let mut hermes = Fake::new(&[]);
        for status in ["running", "ready", "todo"] {
            hermes.status = status;
            assert_eq!(unblock(&place(), |it| hermes.send(it)), Unblocked::Done);
        }
        assert!(hermes.sent.is_empty());
        // The comment still reaches its worker.
        assert_eq!(say(&mut hermes, "Slate.", None), Commented::Done);
    }

    #[test]
    fn a_refusal_or_a_lost_answer_to_unblocking() {
        let mut hermes = Fake::new(&[Fate::Well, Fate::Refuse(409)]);
        let refused = unblock(&place(), |it| hermes.send(it));
        assert_eq!(refused, Unblocked::Refused("Hermes says: blocked by “Measure it”".into()));
        assert!(hermes.sent.is_empty());
        assert_eq!(unblock(&place(), |it| hermes.send(it)), Unblocked::Done, "once more");
        let mut hermes = Fake::new(&[Fate::Well, Fate::LoseAnswer]);
        assert_eq!(unblock(&place(), |it| hermes.send(it)), Unblocked::Done, "it had worked");
        let mut hermes = Fake::new(&[Fate::Well, Fate::LoseAll]);
        assert!(matches!(unblock(&place(), |it| hermes.send(it)), Unblocked::Refused(_)));
        let mut hermes = Fake::new(&[Fate::Offline]);
        assert!(matches!(unblock(&place(), |it| hermes.send(it)), Unblocked::Refused(_)));
    }

    #[test]
    fn only_the_task_proves_on_which_board_it_is() {
        let find = |chat: &str| {
            let chats = ["other".into(), ChatId::from(chat)];
            super::find(&"t_1a2b3c4d".into(), &chats, |request| match request.path {
                path if path.ends_with("/boards") => {
                    let boards =
                        json!({"boards": [{"slug": "default"}, {"slug": "garden"}], "current": "default"});
                    Answer::Said(200, boards)
                }
                path if path.ends_with("?board=garden") => Answer::Said(200, task("blocked")),
                _ => Answer::Said(404, json!({"detail": "task t_1a2b3c4d not found"})),
            })
        };
        assert_eq!(find("local-a").unwrap().0.board, "garden");
        // The first message of this chat only names the task.
        assert!(find("local-c").is_none());
        // Without the plugin, nobody knows.
        let none = |_| Answer::Said(404, json!({"detail": "Not Found"}));
        assert!(super::find(&"t_1a2b3c4d".into(), &["local-a".into()], none).is_none());
    }

    #[test]
    fn the_board_in_use_comes_first() {
        let answer =
            json!({"boards": [{"slug": "default"}, {"slug": ""}, {"slug": "garden"}], "current": "garden"});
        assert_eq!(boards(&answer), ["garden", "default"]);
        assert!(boards(&json!("<html>")).is_empty());
    }
}
