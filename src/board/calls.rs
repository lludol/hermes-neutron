//! What the page of the kanban boards asks Hermes, and the socket that says when something happened on a board.

use super::cards::{Board, Boards};
use crate::{
    api::{Request, Session, escape},
    aside::About,
    ids::KanbanId,
    routines::calls::{Answer, refusal, send},
    transcript::{list, string},
};
use async_channel::Sender;
use async_io::Timer;
use async_tungstenite::{
    WebSocketStream,
    smol::{ConnectStream, connect_async_with_config},
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig},
};
use futures::{FutureExt, StreamExt, select_biased};
use serde_json::Value;
use std::{
    pin::pin,
    time::{Duration, Instant},
};
use ureq::http::Method;

const TIMEOUT: Duration = Duration::from_secs(30);
const PING: Duration = Duration::from_secs(15);
/// Hermes answers each ping, so a longer silence means that the connection is gone.
const MAX_SILENCE: Duration = Duration::from_secs(45);

/// Up to 200 events come at once, and each can have a long text.
const MAX_MESSAGE: usize = 32 << 20;

const PROTOCOL: &str = "hermes-plugin-v1";
const UNREADABLE: &str = "Hermes said something about its kanban board that this app can't read.";

/// What Hermes said to a question.
#[derive(Debug, PartialEq)]
pub enum Said<T> {
    Yes(T),
    /// It has no such board. To the question for the boards, this means that the plugin isn't there or is turned off, or
    /// that this login may not see it.
    No,
    /// Nobody knows, and why.
    Failed(String),
}

fn request(path: String) -> Request {
    Request { method: Method::GET, path, body: None, patience: None }
}

/// Asks in the threads for what can take long. If nobody waits for the answer any more, the question doesn't go out.
async fn ask(session: &Session, request: Request) -> Answer {
    let answer = session.aside(About::Kanban, move |session| send(session, &request)).await;
    answer.unwrap_or_else(|_| Answer::Lost {
        may_have_arrived: true,
        why: "The app couldn't wait for Hermes.".into(),
    })
}

pub async fn boards(session: &Session) -> Said<Boards> {
    match ask(session, request("/api/plugins/kanban/boards".into())).await {
        // An older Hermes answers with its web page.
        Answer::Said(200, answer) => Boards::parse(&answer).map_or(Said::No, Said::Yes),
        answer => refused(answer),
    }
}

pub async fn board(session: &Session, slug: &str) -> Said<Board> {
    read_board(ask(session, board_request(slug)).await, |answer| Board::parse(&answer))
}

/// Reads all about each task, which is several times as much.
pub async fn whole_board(session: &Session, slug: &str) -> Said<Board> {
    read_board(ask(session, whole_request(slug)).await, Board::parse_whole)
}

fn board_request(slug: &str) -> Request {
    let of = if slug.is_empty() { String::new() } else { format!("&board={}", escape(slug)) };
    request(format!("/api/plugins/kanban/board?cards=compact{of}"))
}

fn whole_request(slug: &str) -> Request {
    let of = if slug.is_empty() { String::new() } else { format!("?board={}", escape(slug)) };
    request(format!("/api/plugins/kanban/board{of}"))
}

fn read_board(answer: Answer, parse: fn(Value) -> Option<Board>) -> Said<Board> {
    match answer {
        Answer::Said(200, answer) => parse(answer).map_or(Said::Failed(UNREADABLE.into()), Said::Yes),
        answer => refused(answer),
    }
}

fn refused<T>(answer: Answer) -> Said<T> {
    match answer {
        Answer::Said(408 | 429, answer) => Said::Failed(refusal(429, &answer)),
        Answer::Said(300..500, _) => Said::No,
        Answer::Said(status, answer) => Said::Failed(refusal(status, &answer)),
        Answer::Lost { why, .. } => Said::Failed(why),
    }
}

/// What the socket tells.
#[derive(Debug, PartialEq)]
pub enum Told {
    /// It is there, so nobody has to ask from time to time.
    Open,
    /// Something happened, and this was the last of it.
    News(Option<i64>),
    /// Something happened to these tasks that their small cards may not say. News come right after it.
    Changed(Vec<KanbanId>),
}

/// Why there is no socket any more.
#[derive(Debug, PartialEq)]
pub enum End {
    /// Hermes gives none, and wouldn't a moment later either.
    Refused,
    Lost,
}

fn query(slug: &str, cursor: Option<i64>) -> String {
    let board = (!slug.is_empty()).then(|| format!("board={}", escape(slug)));
    let since = cursor.map(|cursor| format!("since={cursor}"));
    board.into_iter().chain(since).collect::<Vec<_>>().join("&")
}

type Socket = WebSocketStream<ConnectStream>;

/// Connects with a ticket of its own. It waits for answers, so it isn't for the thread that draws.
async fn dial(session: &Session, query: String) -> Result<Socket, End> {
    let ticket = session.run(|client| client.kanban_ticket()).map_err(|_| End::Lost)?;
    let (address, ticket) = ticket.ok_or(End::Refused)?;
    connect(format!("{address}?{query}"), &ticket).await
}

/// No error has the address or the ticket in it.
async fn connect(address: String, ticket: &str) -> Result<Socket, End> {
    let mut request = address.into_client_request().map_err(|_| End::Refused)?;
    let protocols = HeaderValue::try_from(format!("{PROTOCOL}, hermes-plugin-ticket.{ticket}"));
    let mut protocols = protocols.map_err(|_| End::Refused)?;
    protocols.set_sensitive(true);
    request.headers_mut().insert("Sec-WebSocket-Protocol", protocols);
    let limits =
        WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
    let mut handshake = pin!(connect_async_with_config(request, Some(limits)).fuse());
    let mut timeout = FutureExt::fuse(Timer::after(TIMEOUT));
    select_biased! {
        result = handshake => match result {
            Ok((socket, _)) => Ok(socket),
            Err(async_tungstenite::tungstenite::Error::Http(answer)) if answer.status().is_client_error() => {
                Err(End::Refused)
            }
            Err(_) => Err(End::Lost),
        },
        _ = timeout => Err(End::Lost),
    }
}

/// The last event of a message, if it has any.
fn read(text: &str) -> Option<Told> {
    let message: Value = serde_json::from_str(text).ok()?;
    let has_events = message["events"].as_array().is_some_and(|events| !events.is_empty());
    has_events.then(|| Told::News(message["cursor"].as_i64().filter(|it| *it >= 0)))
}

/// What a small card doesn't tell apart from before, such as a second question of an agent.
const SILENT: [&str; 8] = [
    "blocked",
    "block_loop_detected",
    "gave_up",
    "completed",
    "scheduled",
    "linked",
    "unlinked",
    "parent_reopened",
];

/// The tasks of a message to which something like this happened.
fn changed(text: &str) -> Vec<KanbanId> {
    let message: Value = serde_json::from_str(text).unwrap_or_default();
    let events = list(&message["events"]).filter(|event| SILENT.contains(&string(event, "kind")));
    let tasks = events.map(|event| string(event, "task_id")).filter(|id| !id.is_empty());
    tasks.map(|id| KanbanId::new(id.to_owned())).collect()
}

/// Tells what happens on a board after `cursor`, until the connection ends or nobody listens any more.
pub async fn follow(session: Session, slug: String, cursor: Option<i64>, tell: Sender<Told>) -> End {
    match dial(&session, query(&slug, cursor)).await {
        Ok(socket) => listen(socket, tell).await,
        Err(end) => end,
    }
}

async fn listen(mut socket: Socket, tell: Sender<Told>) -> End {
    if tell.try_send(Told::Open).is_err() {
        return End::Lost;
    }
    let (mut last_ping, mut last_heard) = (Instant::now(), Instant::now());
    loop {
        let mut tick = FutureExt::fuse(Timer::at(last_ping + PING));
        let message = select_biased! {
            message = socket.next().fuse() => message,
            _ = tick => {
                last_ping = Instant::now();
                let is_silent = last_heard.elapsed() >= MAX_SILENCE;
                if is_silent || socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return End::Lost;
                }
                continue;
            }
        };
        last_heard = Instant::now();
        match message {
            Some(Ok(Message::Text(text))) => {
                let tasks = changed(&text);
                if !tasks.is_empty() && tell.try_send(Told::Changed(tasks)).is_err() {
                    return End::Lost;
                }
                if read(&text).is_some_and(|told| tell.try_send(told).is_err()) {
                    return End::Lost;
                }
            }
            // The board is gone, or the login may not see it.
            Some(Ok(Message::Close(Some(frame)))) if u16::from(frame.code) == 1008 => return End::Refused,
            Some(Ok(Message::Close(_)) | Err(_)) | None => return End::Lost,
            Some(Ok(_)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random;
    use async_tungstenite::tungstenite::{
        WebSocket, accept_hdr,
        handshake::server::{ErrorResponse, Request, Response},
        protocol::CloseFrame,
    };
    use proptest::prelude::*;
    use serde_json::json;
    use std::{
        net::{TcpListener, TcpStream},
        thread,
    };

    #[test]
    fn asks_for_small_cards_of_one_board() {
        assert_eq!(board_request("a&b").path, "/api/plugins/kanban/board?cards=compact&board=a%26b");
        // Without a name, Hermes takes the board that is in use.
        assert_eq!(board_request("").path, "/api/plugins/kanban/board?cards=compact");
        assert_eq!(whole_request("a&b").path, "/api/plugins/kanban/board?board=a%26b");
        assert_eq!(whole_request("").path, "/api/plugins/kanban/board");
        assert_eq!(query("garden", Some(7)), "board=garden&since=7");
        assert_eq!((query("", None), query("a b", None)), (String::new(), "board=a%20b".into()));
    }

    #[test]
    fn knows_a_hermes_without_the_plugin() {
        let read_board = |answer| super::read_board(answer, |it| Board::parse(&it));
        let said = |status| read_board(Answer::Said(status, json!({"detail": "No"})));
        for status in [302, 400, 403, 404, 405] {
            assert_eq!(said(status), Said::No, "{status}");
        }
        for status in [408, 429, 500, 502] {
            assert!(matches!(said(status), Said::Failed(_)), "{status}");
        }
        assert_eq!(read_board(Answer::Said(200, Value::Null)), Said::Failed(UNREADABLE.into()));
        let lost = Answer::Lost { may_have_arrived: true, why: "Gone.".into() };
        assert_eq!(read_board(lost), Said::Failed("Gone.".into()));
    }

    #[test]
    fn reads_the_cursor_of_the_events() {
        let message =
            |events: Value, cursor: Value| read(&json!({"events": events, "cursor": cursor}).to_string());
        assert_eq!(message(json!([{"id": 8}]), json!(8)), Some(Told::News(Some(8))));
        // Something happened, but where to go on from isn't known.
        for wrong in [json!("8"), json!(-1), json!(null)] {
            assert_eq!(message(json!([{}]), wrong), Some(Told::News(None)));
        }
        assert_eq!(message(json!([]), json!(8)), None);
        for wrong in ["", "{", "[]", "7", "{\"events\": 7}"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn tells_which_tasks_ask_something_else_now() {
        let events = json!({"events": [{"task_id": "t_1", "kind": "blocked"}, {"task_id": "t_2", "kind": "heartbeat"},
            {"kind": "blocked"}, 7, {"task_id": "t_3", "kind": "completed"}], "cursor": 9});
        assert_eq!(changed(&events.to_string()), ["t_1".into(), "t_3".into()]);
        assert!(changed("{").is_empty() && changed("[]").is_empty());
    }

    /// Connects to a machine that does `act`, and listens until it ends.
    fn with_machine(
        act: impl FnOnce(&mut WebSocket<TcpStream>) + Send + 'static,
    ) -> (End, Vec<Told>, [String; 2]) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("ws://{}/events?board=garden&since=7", listener.local_addr().unwrap());
        let machine = thread::spawn(move || {
            let (mut path, mut protocols) = (String::new(), String::new());
            let answer = |request: &Request, mut answer: Response| -> Result<_, ErrorResponse> {
                path = request.uri().to_string();
                protocols = request.headers()["Sec-WebSocket-Protocol"].to_str().unwrap().to_owned();
                answer.headers_mut().insert("Sec-WebSocket-Protocol", PROTOCOL.parse().unwrap());
                Ok(answer)
            };
            let mut socket = accept_hdr(listener.accept().unwrap().0, answer).unwrap();
            act(&mut socket);
            while socket.read().is_ok() {}
            [path, protocols]
        });
        let (tell, told) = async_channel::unbounded();
        let end = futures::executor::block_on(async {
            match connect(address, "secret").await {
                Ok(socket) => listen(socket, tell).await,
                Err(end) => end,
            }
        });
        (end, std::iter::from_fn(|| told.try_recv().ok()).collect(), machine.join().unwrap())
    }

    #[test]
    fn hears_what_happens() {
        let (end, told, [path, protocols]) = with_machine(|socket| {
            for message in [
                json!({"events": [{"id": 8}, {"id": 9}], "cursor": 9}),
                json!("noise"),
                json!({"events": []}),
            ] {
                socket.send(Message::text(message.to_string())).unwrap();
            }
            socket.close(None).unwrap();
        });
        assert_eq!((end, told), (End::Lost, vec![Told::Open, Told::News(Some(9))]));
        // The ticket isn't in the address, which can end up in a log.
        assert_eq!(path, "/events?board=garden&since=7");
        assert_eq!(protocols, "hermes-plugin-v1, hermes-plugin-ticket.secret");
    }

    #[test]
    fn a_board_that_is_gone_isn_t_asked_for_again() {
        let (end, ..) = with_machine(|socket| {
            let frame = CloseFrame { code: 1008.into(), reason: "".into() };
            socket.close(Some(frame)).unwrap();
        });
        assert_eq!(end, End::Refused);
    }

    proptest! {
        #[test]
        fn random_messages_never_panic(text in random::text(&["{\"events\":[", "{}", "],\"cursor\":", "9", "}"])) {
            read(&text);
            changed(&text);
        }
    }
}
