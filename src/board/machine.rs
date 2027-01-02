//! What the page knows of the kanban boards of one machine, and when it asks for more. It asks nothing itself.

use super::{
    Source, Spot,
    calls::Said,
    cards::{Board, Boards, Card},
};
use crate::{
    ago::{user_zone, when},
    api::Session,
    ids::KanbanId,
    settings::defaults::sentence,
};
use async_channel::Sender;
use gpui::{SharedString, Task};
use jiff::Timestamp;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// The board is read at most this often, however much happens on it.
pub const PACE: Duration = Duration::from_secs(2);

/// Without the socket, or after a question that failed, it is read again after this.
pub const PAUSE: Duration = Duration::from_secs(15);

/// How long the list of the boards counts as right.
const BOARDS_PAUSE: Duration = Duration::from_secs(5 * 60);

/// What is asked of a machine by itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Job {
    Nothing,
    /// Whether it has boards, once.
    Probe,
    /// What is on its board, as long as the page is in view.
    Watch,
}

/// What comes after an answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Next {
    Go,
    /// The board isn't there any more, so Hermes is asked which ones there are.
    Look,
    /// To ask again later.
    Wait,
    /// Nothing, until the user opens the page again or asks for it.
    Stop,
}

pub struct Machine {
    pub source: Source,
    /// The login that all of this came with.
    login: Option<Session>,
    /// Whether its Hermes has the plugin, and this login may see it. It is missing until that is known.
    pub has_board: Option<bool>,
    pub boards: Boards,
    /// When Hermes said that last.
    boards_at: Option<Instant>,
    /// The board that the user chose.
    pub chosen: Option<String>,
    /// The one board that is read here, if it isn't that of the page.
    pub only: Option<String>,
    pub board: Option<Board>,
    read_at: Option<(Instant, Timestamp)>,
    /// Why the last question has no answer.
    pub error: Option<SharedString>,
    /// The user wants all of it again, and waits for it.
    pub is_refreshing: bool,
    /// The socket is there.
    pub is_live: bool,
    /// The board that the socket is for, also if Hermes gave none.
    pub hears: Option<String>,
    /// Ends its questions if it is dropped.
    pub asking: Task<()>,
    pub hearing: Task<()>,
    /// The questions about single tasks, as long as there are some.
    pub looking: Option<Task<()>>,
    /// Has the board read again.
    pub news: Option<Sender<()>>,
}

impl Machine {
    pub fn new(source: Source) -> Self {
        Self {
            login: source.session.clone(),
            source,
            has_board: None,
            boards: Boards::default(),
            boards_at: None,
            chosen: None,
            only: None,
            board: None,
            read_at: None,
            error: None,
            is_refreshing: false,
            is_live: false,
            hears: None,
            asking: Task::ready(()),
            hearing: Task::ready(()),
            looking: None,
            news: None,
        }
    }

    /// Reads another board than the one that the page shows.
    pub fn of_board(source: Source, slug: String) -> Self {
        Self { only: Some(slug), ..Self::new(source) }
    }

    /// Which board is read here.
    pub fn spot(&self) -> Spot {
        Spot { machine: self.source.id.clone(), other: self.only.clone() }
    }

    /// Whether this is another login than the one that all of this came with.
    pub fn is_other_login(&self, source: &Source) -> bool {
        source.session.is_some() && self.login != source.session
    }

    /// Takes over its name and its connection. Returns whether that is another connection or none.
    pub fn take_source(&mut self, source: Source) -> bool {
        let is_same = self.source.session == source.session;
        self.source = source;
        let session = &self.source.session;
        if session.is_some() && self.login != *session {
            // It can lead to another Hermes.
            let (chosen, only) = (self.chosen.take(), self.only.take());
            *self = Self { chosen, only, ..Self::new(self.source.clone()) };
        }
        !is_same
    }

    pub fn job(&self, is_in_view: bool) -> Job {
        match &self.source.session {
            None => Job::Nothing,
            Some(_) if is_in_view => Job::Watch,
            Some(_) if self.has_board.is_none() => Job::Probe,
            Some(_) => Job::Nothing,
        }
    }

    /// Whether the board is read again after a while, although nobody said that something happened.
    pub fn is_due(&self, is_in_use: bool) -> bool {
        is_in_use && (!self.is_live || self.error.is_some())
    }

    /// Whether it is time for that when the user comes back to the window.
    pub fn is_old(&self) -> bool {
        self.is_due(true) && self.read_at.is_none_or(|(at, _)| at.elapsed() >= PAUSE)
    }

    /// Ends all questions, and the socket. What is known stays.
    pub fn stop(&mut self) {
        (self.asking, self.hearing) = (Task::ready(()), Task::ready(()));
        (self.news, self.hears, self.looking) = (None, None, None);
        (self.is_live, self.is_refreshing) = (false, false);
    }

    /// The name of the board for Hermes.
    pub fn slug(&self) -> String {
        self.only.clone().unwrap_or_else(|| self.boards.shown(self.chosen.as_deref()).to_owned())
    }

    /// Whether Hermes is asked for its boards once more, the next time that it is asked something. It doesn't say when there
    /// is a new one.
    pub fn wants_boards(&self) -> bool {
        self.boards_at.is_some_and(|at| at.elapsed() >= BOARDS_PAUSE)
    }

    pub fn take_boards(&mut self, said: Said<Boards>) -> Next {
        match said {
            Said::Yes(boards) => {
                let before = self.slug();
                (self.boards, self.has_board) = (boards, Some(true));
                self.boards_at = Some(Instant::now());
                if self.slug() != before {
                    self.forget_board();
                }
                Next::Go
            }
            Said::No => {
                (self.has_board, self.error, self.is_refreshing) = (Some(false), None, false);
                self.boards = Boards::default();
                self.forget_board();
                Next::Stop
            }
            Said::Failed(why) => self.fail(why),
        }
    }

    /// Takes over what is on the board. `is_sure` says whether Hermes just said that it has it.
    pub fn take_board(&mut self, said: Said<Board>, is_sure: bool) -> Next {
        match said {
            Said::Yes(board) => {
                (self.board, self.error, self.is_refreshing) = (Some(board), None, false);
                self.read_at = Some((Instant::now(), Timestamp::now()));
                Next::Go
            }
            Said::No if !is_sure => Next::Look,
            Said::No => self.fail("Hermes doesn't show this board".into()),
            Said::Failed(why) => self.fail(why),
        }
    }

    fn fail(&mut self, why: String) -> Next {
        (self.error, self.is_refreshing) = (Some(sentence(why).into()), false);
        Next::Wait
    }

    /// Another board is shown, and this one must not be taken for it.
    pub fn forget_board(&mut self) {
        (self.board, self.read_at) = (None, None);
    }

    /// The cards of the profiles that aren't hidden.
    pub fn cards(&self) -> Vec<Arc<Card>> {
        let is_shown =
            |card: &&Arc<Card>| card.assignee.as_ref().is_none_or(|it| !self.source.hidden.contains(it));
        self.board.iter().flat_map(|board| &board.cards).filter(is_shown).cloned().collect()
    }

    /// How a task is on the board now, if it is still there.
    pub fn card(&self, id: &KanbanId) -> Option<Arc<Card>> {
        self.cards().into_iter().find(|card| card.id == *id)
    }

    /// The clock of the machine, as far as this is known.
    pub fn now(&self) -> Option<f64> {
        let (at, _) = self.read_at?;
        Some(self.board.as_ref()?.now? + at.elapsed().as_secs_f64())
    }

    /// Whether the first answer is still to come.
    pub fn is_loading(&self) -> bool {
        let is_first = self.board.is_none() && self.error.is_none() && self.has_board != Some(false);
        self.source.session.is_some() && (is_first || self.is_refreshing)
    }

    /// What a line above the cards says of it, if they can't be right.
    pub fn note(&self) -> Option<String> {
        let name = &self.source.name;
        let last = self.read_at.map(|(_, at)| when(at, Timestamp::now(), &user_zone()));
        match (&self.source.session, &self.error, last) {
            _ if self.has_board == Some(false) => None,
            (None, _, Some(last)) => {
                Some(format!("There is no connection to {name}, so its tasks can be old. Last read: {last}"))
            }
            (None, _, None) => Some(format!("There is no connection to {name}, so its tasks are missing.")),
            (_, Some(why), Some(last)) => {
                Some(format!("The tasks of {name} can't be read now. {why} Last read: {last}"))
            }
            (_, Some(why), None) => Some(format!("The tasks of {name} are missing. {why}")),
            _ => None,
        }
    }
}

/// What the page says in place of the columns, if there are none.
#[derive(Debug, PartialEq)]
pub enum Instead {
    Loading,
    Sentence(String),
}

/// What is there if no machine has a board.
pub fn instead(machines: &[Machine]) -> Option<Instead> {
    if machines.iter().any(|it| it.board.is_some()) {
        return None;
    }
    if machines.iter().any(Machine::is_loading) {
        return Some(Instead::Loading);
    }
    let error = machines.iter().filter(|it| it.source.session.is_some()).find_map(|it| it.error.as_ref());
    let is_connected = machines.iter().any(|it| it.source.session.is_some());
    // They can have a board, which isn't known yet.
    let away = machines.iter().filter(|it| it.source.session.is_none() && it.has_board != Some(false));
    let away = away.map(|it| &*it.source.name).collect::<Vec<_>>().join(", ");
    Some(Instead::Sentence(match error {
        Some(why) => format!("The kanban board can't be read. {why}"),
        None if !is_connected => "There is no connection to Hermes.".into(),
        None if !away.is_empty() => format!("There is no connection to {away}."),
        None => "This Hermes has no kanban board.".into(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::cards::Column;
    use crate::config::Config;
    use serde_json::{Value, json};

    fn session() -> Session {
        let config = Config { url: "http://localhost:1".into(), username: "me".into(), password: "x".into() };
        Session::new(config, None)
    }

    fn machine(name: &'static str) -> Machine {
        let session = Some(session());
        Machine::new(Source { id: name.into(), name: name.into(), session, hidden: vec!["secret".into()] })
    }

    fn boards(slugs: &[&str]) -> Said<Boards> {
        let list: Vec<_> = slugs.iter().map(|slug| json!({"slug": slug, "name": slug})).collect();
        Said::Yes(Boards::parse(&json!({"boards": list, "current": slugs[0]})).unwrap())
    }

    fn board(tasks: Value) -> Said<Board> {
        let board = json!({"columns": [{"name": "todo", "tasks": tasks}], "now": 500});
        Said::Yes(Board::parse(&board).unwrap())
    }

    fn sentence(machines: &[Machine]) -> String {
        match instead(machines) {
            Some(Instead::Sentence(text)) => text,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn nothing_is_asked_while_the_page_is_not_in_view() {
        let mut home = machine("Home");
        // Only whether there is a board, for the icon, and that once.
        assert_eq!((home.job(false), home.job(true)), (Job::Probe, Job::Watch));
        for has_board in [true, false] {
            home.has_board = Some(has_board);
            assert_eq!((home.job(false), home.job(true)), (Job::Nothing, Job::Watch));
        }
        home.source.session = None;
        assert_eq!((home.job(false), home.job(true)), (Job::Nothing, Job::Nothing));
    }

    #[test]
    fn without_the_socket_it_asks_only_while_the_window_is_in_use() {
        let mut home = machine("Home");
        assert_eq!((home.is_due(true), home.is_due(false)), (true, false));
        home.is_live = true;
        assert!(!home.is_due(true));
        // The socket is there, but the last question failed.
        home.take_board(Said::Failed("No".into()), false);
        assert_eq!((home.is_due(true), home.is_due(false)), (true, false));
        home.stop();
        assert!(home.is_old());
        home.take_board(board(json!([])), true);
        assert!(!home.is_old());
    }

    #[test]
    fn a_hermes_without_the_plugin_has_no_board() {
        let mut home = machine("Home");
        assert_eq!(instead(&[]), Some(Instead::Sentence("There is no connection to Hermes.".into())));
        assert_eq!(instead(std::slice::from_ref(&home)), Some(Instead::Loading));
        assert_eq!(home.take_boards(Said::No), Next::Stop);
        assert_eq!((home.has_board, home.note()), (Some(false), None));
        // The other machine can have one.
        let mut server = machine("Server");
        server.source.session = None;
        assert_eq!(sentence(std::slice::from_ref(&server)), "There is no connection to Hermes.");
        let mut both = [home, server];
        assert_eq!(sentence(&both), "There is no connection to Server.");
        both[1].has_board = Some(false);
        assert_eq!(sentence(&both), "This Hermes has no kanban board.");
    }

    #[test]
    fn the_plugin_can_be_turned_off_while_the_page_is_open() {
        let mut home = machine("Home");
        assert_eq!(home.take_boards(boards(&["garden"])), Next::Go);
        assert_eq!(home.take_board(board(json!([{"id": "t_1"}])), true), Next::Go);
        // It can also be only this board that is gone, so Hermes is asked which ones there are.
        assert_eq!(home.take_board(Said::No, false), Next::Look);
        assert_eq!((home.take_boards(Said::No), home.cards().len()), (Next::Stop, 0));
        // Hermes has it and doesn't show it. That isn't asked about over and over.
        home.take_boards(boards(&["garden"]));
        assert_eq!(home.take_board(Said::No, true), Next::Wait);
        assert!(home.error.is_some());
    }

    #[test]
    fn a_board_that_is_gone_gives_way_to_the_one_in_use() {
        let mut home = machine("Home");
        home.take_boards(boards(&["garden", "house"]));
        home.chosen = Some("house".into());
        assert_eq!(home.slug(), "house");
        home.take_board(board(json!([{"id": "t_1"}])), true);
        home.take_boards(boards(&["garden", "house"]));
        assert_eq!(home.cards().len(), 1);
        home.take_boards(boards(&["garden"]));
        // Its cards aren't those of the other one.
        assert_eq!((&*home.slug(), home.cards().len()), ("garden", 0));
    }

    #[test]
    fn a_board_besides_the_one_of_the_page_stays_the_same_one() {
        let mut balcony = Machine::of_board(machine("Home").source, "balcony".into());
        balcony.take_boards(boards(&["main", "balcony"]));
        assert_eq!(balcony.slug(), "balcony");
        assert_eq!(balcony.spot(), Spot { machine: "Home".into(), other: Some("balcony".into()) });
        // Also with another login.
        let source = Source { session: Some(session()), ..balcony.source.clone() };
        balcony.take_source(source);
        assert_eq!(balcony.slug(), "balcony");
        assert_eq!(machine("Home").spot(), Spot { machine: "Home".into(), other: None });
    }

    #[test]
    fn a_task_is_followed_from_column_to_column_until_it_is_gone() {
        let mut home = machine("Home");
        home.take_boards(boards(&["main"]));
        for (state, column) in [("todo", Column::ToDo), ("running", Column::Running), ("done", Column::Done)]
        {
            home.take_board(board(json!([{"id": "t_1", "status": state}, {"id": "t_2"}])), true);
            assert_eq!(home.card(&"t_1".into()).unwrap().column, column);
        }
        // Then the panel keeps the card that it has.
        home.take_board(board(json!([{"id": "t_2"}])), true);
        assert_eq!(home.card(&"t_1".into()), None);
    }

    #[test]
    fn one_machine_of_several_can_fail() {
        let (mut home, mut server) = (machine("Home"), machine("Server"));
        for it in [&mut home, &mut server] {
            it.take_boards(boards(&["garden"]));
        }
        home.take_board(board(json!([{"id": "t_1"}])), true);
        assert_eq!(server.take_board(Said::Failed("It broke".into()), true), Next::Wait);
        assert_eq!(home.note(), None);
        assert_eq!(server.note().as_deref(), Some("The tasks of Server are missing. It broke."));
        assert_eq!(instead(&[home, server]), None);
        let mut alone = machine("Server");
        alone.take_boards(Said::Failed("It broke".into()));
        assert_eq!(sentence(&[alone]), "The kanban board can't be read. It broke.");
    }

    #[test]
    fn the_cards_stay_when_the_connection_is_lost() {
        let mut home = machine("Home");
        home.take_boards(boards(&["garden"]));
        home.take_board(board(json!([{"id": "t_1"}])), true);
        home.take_board(Said::Failed("It broke".into()), true);
        let note = home.note().unwrap();
        assert!(
            note.starts_with("The tasks of Home can't be read now. It broke. Last read: Today at "),
            "{note}"
        );
        let before = home.source.clone();
        assert!(home.take_source(Source { session: None, ..before.clone() }));
        let note = home.note().unwrap();
        assert!(
            note.starts_with("There is no connection to Home, so its tasks can be old. Last read: "),
            "{note}"
        );
        assert_eq!((home.cards().len(), home.now() >= Some(500.)), (1, true));
        // The same login is the same Hermes.
        assert!(home.take_source(before.clone()));
        assert!(!home.take_source(Source { name: "House".into(), ..before.clone() }));
        assert_eq!(home.cards().len(), 1);
        assert!(home.take_source(Source { session: Some(session()), ..before }));
        assert_eq!((home.cards().len(), home.has_board), (0, None));
    }

    #[test]
    fn what_a_hidden_profile_has_is_hidden() {
        let mut home = machine("Home");
        let tasks =
            json!([{"id": "t_1", "assignee": "secret"}, {"id": "t_2", "assignee": "work"}, {"id": "t_3"}]);
        home.take_board(board(tasks), true);
        let ids: Vec<_> = home.cards().iter().map(|it| it.id.to_string()).collect();
        assert_eq!(ids, ["t_2", "t_3"]);
    }
}
