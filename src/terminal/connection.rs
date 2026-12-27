//! The connection to a shell of Hermes: `/api/host-terminal`. A shell goes on for 15 minutes without a connection, and
//! the one who has its token gets back to it. The token is in memory only, and in no error.

use super::screen::{Shared, Size};
use crate::{
    api::{self, Session, escape},
    ids::ProfileId,
};
use async_channel::{Receiver, Sender};
use async_io::Timer;
use async_tungstenite::{
    WebSocketStream,
    smol::{ConnectStream, connect_async_with_config},
    tungstenite::{
        self, Message,
        client::IntoClientRequest,
        http::HeaderValue,
        protocol::{CloseFrame, WebSocketConfig},
    },
};
use futures::{FutureExt, StreamExt, channel::oneshot, future::poll_fn, select_biased};
use serde::Deserialize;
use std::{
    pin::pin,
    sync::{Mutex, MutexGuard, PoisonError, atomic::AtomicU64, atomic::Ordering, mpsc},
    task::Poll,
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(30);
const PING: Duration = Duration::from_secs(15);
/// Hermes answers each ping, so a longer silence means that the connection is gone.
const MAX_SILENCE: Duration = Duration::from_secs(45);

/// A long paste goes out in parts, so that nothing waits for all of it.
const PART: usize = 16 << 10;

/// Hermes keeps 1 MB of the output, and sends it at once.
const MAX_MESSAGE: usize = 8 << 20;

/// The pauses before the app tries once more to end a shell. Then Hermes does it, after 15 minutes.
const END_PAUSES: [u64; 3] = [0, 1, 4];

/// How long the app waits for that when it is closed.
const PATIENCE: Duration = Duration::from_secs(3);

const PROTOCOL: &str = "hermes-gateway-v1";
const META: &str = "\0HERMES_TERMINAL_META:";

/// A shell that Hermes has. It is as good as a password, so there is no way to print it.
#[derive(Clone)]
pub struct Shell {
    id: u64,
    session: Session,
    profile: ProfileId,
    token: String,
}

/// The shells that the app has begun and not ended.
static SHELLS: Mutex<Vec<Shell>> = Mutex::new(Vec::new());

fn shells() -> MutexGuard<'static, Vec<Shell>> {
    SHELLS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What Hermes says before the output.
#[derive(Deserialize)]
struct Meta {
    #[serde(rename = "terminalId")]
    id: String,
    #[serde(default)]
    reconnected: bool,
    /// Older output is gone.
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    closed: bool,
}

impl Meta {
    fn parse(text: &str) -> Option<Self> {
        let meta: Self = serde_json::from_str(text.strip_prefix(META)?).ok()?;
        // It becomes a part of an address.
        let is_token = |it: u8| it.is_ascii_alphanumeric() || matches!(it, b'-' | b'_');
        (meta.id.len() == 43 && meta.id.bytes().all(is_token)).then_some(meta)
    }
}

/// Why there is no connection.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// This Hermes has no terminals.
    Missing,
    /// It doesn't let the user in, and why.
    SignedOut(String),
    /// It refused the connection.
    Refused,
    Unreachable(String),
}

/// How a connection ended: what Hermes said, if it said something.
#[derive(Clone, Debug, PartialEq)]
pub struct Closed(pub Option<(u16, String)>);

/// Why a terminal has no shell any more, or got none.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    /// The shell ended, such as with `exit`.
    Exited,
    /// Hermes doesn't have it any more.
    Expired,
    /// It is connected elsewhere.
    Taken,
    Refused,
    /// Hermes has as many as it takes.
    Full,
    /// Hermes couldn't start it, and wrote why.
    Broken,
    Missing,
    SignedOut(String),
    Failed(String),
    /// There is no connection to the machine.
    Offline,
    /// The user changed the address or the login of the machine.
    Moved,
}

/// What comes after a connection ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    /// To connect to the same shell again.
    Again,
    Stop(End),
}

/// What to do when Hermes ended a connection. A shell that the app doesn't know, since the connection ended before that,
/// can't be found again, and a new one comes only with a click.
pub fn after(closed: &Closed, is_known: bool) -> Next {
    let again = |end| if is_known { Next::Again } else { Next::Stop(end) };
    let (code, reason) = closed.0.as_ref().map_or((0, ""), |(code, reason)| (*code, reason.as_str()));
    match code {
        4410 if reason == "Process exited" => Next::Stop(End::Exited),
        4410 => Next::Stop(End::Expired),
        4409 => Next::Stop(End::Taken),
        4403 => Next::Stop(End::Refused),
        // The login ended. The next ticket comes with a new one.
        4401 => again(End::SignedOut("Hermes ended the login.".into())),
        1013 => again(End::Full),
        1011 => again(End::Broken),
        _ => again(End::Failed("The connection was lost.".into())),
    }
}

/// The same if there was no connection. `tries` counts those that Hermes refused.
pub fn after_failure(failure: Failure, is_known: bool, tries: usize) -> Next {
    match failure {
        Failure::Missing => Next::Stop(End::Missing),
        Failure::SignedOut(why) => Next::Stop(End::SignedOut(why)),
        Failure::Refused if !is_known || tries >= 3 => Next::Stop(End::Refused),
        Failure::Unreachable(why) if !is_known => Next::Stop(End::Failed(why)),
        Failure::Refused | Failure::Unreachable(_) => Next::Again,
    }
}

pub type Socket = WebSocketStream<ConnectStream>;

/// Which shell to connect to.
pub enum Goal<'a> {
    New,
    Known(&'a Shell),
    End(&'a Shell),
}

fn query(profile: &str, goal: &Goal, Size { columns, rows }: Size) -> String {
    let profile = escape(profile);
    match goal {
        Goal::New => format!("cols={columns}&rows={rows}&profile={profile}"),
        Goal::Known(shell) => {
            format!("cols={columns}&rows={rows}&profile={profile}&attach={}", shell.token)
        }
        Goal::End(shell) => format!("profile={profile}&attach={}&action=close", shell.token),
    }
}

/// Connects with a ticket of its own. It waits for answers, so it isn't for the thread that draws.
/// The size is asked for once the ticket is here, since the terminal may just get its place in the window.
pub async fn dial(
    session: &Session,
    profile: &ProfileId,
    goal: Goal<'_>,
    size: impl Fn() -> Size,
) -> Result<Socket, Failure> {
    let ticket = session.run(|client| client.terminal_ticket()).map_err(|error| {
        let why = error.to_string();
        if error.is::<api::Refusal>() { Failure::SignedOut(why) } else { Failure::Unreachable(why) }
    })?;
    let (address, ticket) = ticket.ok_or(Failure::Missing)?;
    // The errors below must not repeat the address or the ticket.
    let unreachable = || Failure::Unreachable("Can't connect to Hermes.".into());
    let request = format!("{address}?{}", query(profile, &goal, size())).into_client_request();
    let mut request = request.map_err(|_| unreachable())?;
    let protocols = HeaderValue::try_from(format!("{PROTOCOL}, hermes-gateway-ticket.{ticket}"));
    let mut protocols = protocols.map_err(|_| unreachable())?;
    protocols.set_sensitive(true);
    request.headers_mut().insert("Sec-WebSocket-Protocol", protocols);
    let limits =
        WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
    let mut handshake = pin!(connect_async_with_config(request, Some(limits)).fuse());
    let mut timeout = FutureExt::fuse(Timer::after(TIMEOUT));
    select_biased! {
        result = handshake => match result {
            Ok((socket, _)) => Ok(socket),
            Err(tungstenite::Error::Http(answer)) if answer.status() == 403 => Err(Failure::Refused),
            Err(tungstenite::Error::Http(answer)) if answer.status() == 404 => Err(Failure::Missing),
            Err(_) => Err(unreachable()),
        },
        _ = timeout => Err(Failure::Unreachable("Hermes doesn't answer.".into())),
    }
}

/// What goes to the shell.
#[derive(Debug, PartialEq)]
pub enum Out {
    Keys(Vec<u8>),
    /// The size of the screen changed. It is read when it goes out.
    Size,
    /// Another size for a moment, so that a program with the whole screen draws all of it again.
    OtherSize,
}

fn resized(Size { columns, rows }: Size, is_other: bool) -> Message {
    let rows = match rows {
        _ if !is_other => rows,
        2 => 3,
        _ => rows - 1,
    };
    Message::text(format!("\x1b[RESIZE:{columns};{rows}]"))
}

/// Lets the other work of this thread go on.
async fn make_way() {
    let mut was_here = false;
    poll_fn(|context| {
        if was_here {
            return Poll::Ready(());
        }
        was_here = true;
        context.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// Reads and writes until the connection ends. What isn't sent by then never is. `opened` gets the shell once Hermes
/// says which one it is, and `changed` a word whenever there is something to draw.
pub async fn follow(
    socket: Socket,
    (session, profile): (Session, ProfileId),
    shared: &Shared,
    to_send: Receiver<Out>,
    opened: oneshot::Sender<Shell>,
    changed: Sender<()>,
) -> Closed {
    let (mut sender, mut receiver) = socket.split();
    let (answers, to_answer) = async_channel::unbounded();
    let answer = |out| _ = answers.try_send(out);
    // What a program gets as an answer to what it wrote.
    let reply = |reply: String| {
        if !reply.is_empty() {
            answer(Out::Keys(reply.into_bytes()));
        }
    };
    let write = async {
        let mut last_ping = Instant::now();
        loop {
            let mut tick = FutureExt::fuse(Timer::at(last_ping + PING));
            let out = select_biased! {
                _ = tick => None,
                out = to_send.recv().fuse() => match out {
                    Ok(out) => Some(out),
                    Err(_) => break,
                },
                out = to_answer.recv().fuse() => match out {
                    Ok(out) => Some(out),
                    Err(_) => break,
                },
            };
            let result = match out {
                None => {
                    last_ping = Instant::now();
                    sender.send(Message::Ping(Vec::new().into())).await
                }
                Some(Out::Size) => sender.send(resized(shared.size(), false)).await,
                Some(Out::OtherSize) => sender.send(resized(shared.size(), true)).await,
                Some(Out::Keys(keys)) => {
                    let mut result = Ok(());
                    for part in keys.chunks(PART) {
                        result = sender.send(Message::binary(part.to_vec())).await;
                        if result.is_err() {
                            break;
                        }
                    }
                    result
                }
            };
            if result.is_err() {
                break;
            }
        }
        Closed(None)
    };
    let read = async {
        let mut opened = Some(opened);
        // What Hermes kept comes once after the first message, and may be empty.
        let mut kept = None;
        let mut last_heard = Instant::now();
        loop {
            let held = shared.held_until();
            let mut shown = FutureExt::fuse(Timer::at(held.unwrap_or(last_heard + MAX_SILENCE)));
            let message = select_biased! {
                message = receiver.next().fuse() => message,
                _ = shown => {
                    if held.is_some() {
                        shared.show_held();
                        changed.try_send(()).ok();
                    }
                    if last_heard.elapsed() >= MAX_SILENCE {
                        return Closed(None);
                    }
                    continue;
                }
            };
            last_heard = Instant::now();
            let (bytes, is_quiet) = match message {
                Some(Ok(Message::Text(text))) => match (opened.take(), Meta::parse(&text)) {
                    (Some(opened), Some(meta)) => {
                        kept = Some((meta.reconnected, meta.truncated));
                        let shell = Shell::new(&session, &profile, meta.id);
                        if let Err(shell) = opened.send(shell) {
                            // The tab was closed meanwhile.
                            shell.end().await;
                            return Closed(None);
                        }
                        continue;
                    }
                    // Hermes says in the terminal why it can't start a shell.
                    (sender, None) => {
                        opened = sender;
                        (text.as_bytes().to_vec(), true)
                    }
                    (None, Some(_)) => continue,
                },
                Some(Ok(Message::Binary(bytes))) => match kept.take() {
                    Some((is_back, is_cut)) => {
                        if is_back {
                            shared.lock().reset();
                        }
                        let replies = shared.read(&bytes);
                        // It asked before the connection was lost, and has the answer.
                        if !is_back {
                            reply(replies);
                        }
                        if is_cut {
                            answer(Out::OtherSize);
                        }
                        answer(Out::Size);
                        changed.try_send(()).ok();
                        continue;
                    }
                    None => (bytes.to_vec(), false),
                },
                Some(Ok(Message::Close(frame))) => {
                    let said = |frame: CloseFrame| (frame.code.into(), frame.reason.to_string());
                    return Closed(frame.map(said));
                }
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return Closed(None),
            };
            let replies = shared.read(&bytes);
            if !is_quiet {
                reply(replies);
            }
            changed.try_send(()).ok();
            make_way().await;
        }
    };
    let (mut write, mut read) = (pin!(write.fuse()), pin!(read.fuse()));
    select_biased! {
        // It knows what Hermes said.
        closed = read => closed,
        closed = write => {
            // Hermes may have said it before the connection broke.
            let mut timeout = FutureExt::fuse(Timer::after(Duration::from_secs(1)));
            select_biased! {
                said = read => said,
                _ = timeout => closed,
            }
        }
    }
}

impl PartialEq for Shell {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Shell {
    fn new(session: &Session, profile: &ProfileId, token: String) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut shells = shells();
        // The one that the app came back to.
        if let Some(shell) = shells.iter().find(|shell| shell.token == token) {
            return shell.clone();
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let shell = Self { id, session: session.clone(), profile: profile.clone(), token };
        shells.push(shell.clone());
        shell
    }

    /// Hermes doesn't have it any more.
    pub fn forget(&self) {
        shells().retain(|shell| shell.id != self.id);
    }

    /// Has Hermes end the shell, and with it what it runs.
    pub async fn end(&self) {
        for pause in END_PAUSES {
            Timer::after(Duration::from_secs(pause)).await;
            if self.end_once().await {
                break;
            }
        }
        self.forget();
    }

    /// Returns whether the shell is gone, or whether it makes no sense to try again.
    async fn end_once(&self) -> bool {
        let mut socket = match dial(&self.session, &self.profile, Goal::End(self), || Size::new(80, 24)).await
        {
            Ok(socket) => socket,
            Err(Failure::Unreachable(_) | Failure::Refused) => return false,
            Err(Failure::Missing | Failure::SignedOut(_)) => return true,
        };
        let mut timeout = FutureExt::fuse(Timer::after(TIMEOUT));
        loop {
            let message = select_biased! {
                message = socket.next().fuse() => message,
                _ = timeout => return false,
            };
            match message {
                Some(Ok(Message::Text(text))) if Meta::parse(&text).is_some_and(|it| it.closed) => {
                    return true;
                }
                Some(Ok(Message::Close(Some(frame)))) => {
                    return matches!(frame.code.into(), 1000 | 4403 | 4410);
                }
                Some(Ok(Message::Close(None)) | Err(_)) | None => return false,
                Some(Ok(_)) => {}
            }
        }
    }
}

/// Ends all shells, for the end of the app. This waits a little for Hermes. It ends the others itself after 15 minutes.
pub fn end_all() {
    let shells = std::mem::take(&mut *shells());
    let (sender, ended) = mpsc::channel();
    let count = shells.len();
    for shell in shells {
        let sender = sender.clone();
        thread::spawn(move || {
            futures::executor::block_on(shell.end_once());
            sender.send(()).ok();
        });
    }
    let end = Instant::now() + PATIENCE;
    for _ in 0..count {
        if ended.recv_timeout(end.saturating_duration_since(Instant::now())).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Config,
        terminal::screen::{Own, Screen},
    };
    use std::net::TcpListener;
    use tungstenite::{
        WebSocket, accept_hdr,
        handshake::server::{ErrorResponse, Request, Response},
        protocol::frame::coding::CloseCode,
    };

    const TOKEN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNO-_";

    fn closed(code: u16, reason: &str) -> Closed {
        Closed(Some((code, reason.into())))
    }

    #[test]
    fn knows_what_each_end_means() {
        let ends = [
            (4410, "Process exited", End::Exited),
            (4410, "Terminal or profile expired; open a new terminal", End::Expired),
            (4410, "", End::Expired),
            (4409, "", End::Taken),
            (4403, "Terminal belongs to another identity or profile", End::Refused),
        ];
        for (code, reason, end) in ends {
            for is_known in [true, false] {
                assert_eq!(after(&closed(code, reason), is_known), Next::Stop(end.clone()), "{code}");
            }
        }
        // The shell goes on, and the app has its token.
        for code in [4401, 1013, 1011, 1012, 1001, 1006, 1000, 4999] {
            assert_eq!(after(&closed(code, ""), true), Next::Again, "{code}");
        }
        assert_eq!(after(&Closed(None), true), Next::Again);
        // A new shell never comes by itself.
        assert_eq!(after(&closed(1013, "Terminal capacity reached"), false), Next::Stop(End::Full));
        assert_eq!(after(&closed(1011, ""), false), Next::Stop(End::Broken));
        assert!(matches!(after(&closed(4401, ""), false), Next::Stop(End::SignedOut(_))));
        assert!(matches!(after(&Closed(None), false), Next::Stop(End::Failed(_))));
        assert!(matches!(after(&closed(1001, ""), false), Next::Stop(End::Failed(_))));
    }

    #[test]
    fn knows_what_comes_after_a_failure() {
        let lost = || Failure::Unreachable("Hermes doesn't answer.".into());
        assert_eq!(after_failure(lost(), true, 100), Next::Again);
        assert_eq!(after_failure(lost(), false, 0), Next::Stop(End::Failed("Hermes doesn't answer.".into())));
        assert_eq!(after_failure(Failure::Refused, true, 2), Next::Again);
        assert_eq!(after_failure(Failure::Refused, true, 3), Next::Stop(End::Refused));
        assert_eq!(after_failure(Failure::Refused, false, 0), Next::Stop(End::Refused));
        for is_known in [true, false] {
            assert_eq!(after_failure(Failure::Missing, is_known, 0), Next::Stop(End::Missing));
        }
    }

    #[test]
    fn reads_which_shell_it_is() {
        let meta = |text: &str| Meta::parse(&format!("{META}{text}"));
        let good = format!(r#"{{"shell":"bash","terminalId":"{TOKEN}","cwd":"/","reconnected":true}}"#);
        assert!(
            meta(&good).is_some_and(|it| it.id == TOKEN && it.reconnected && !it.truncated && !it.closed)
        );
        assert!(Meta::parse(&good).is_none());
        for id in ["", "short", &format!("{TOKEN}x"), &TOKEN.replace('a', "&"), &TOKEN.replace('a', "/")] {
            assert!(meta(&format!(r#"{{"terminalId":"{id}"}}"#)).is_none(), "{id}");
        }
    }

    fn session() -> Session {
        let config = Config { url: "http://localhost:1".into(), username: "me".into(), password: "x".into() };
        Session::new(config, None)
    }

    #[test]
    fn names_the_shell_and_the_profile() {
        let shell = Shell { id: 0, session: session(), profile: "a&b".into(), token: TOKEN.into() };
        let size = Size::new(80, 24);
        assert_eq!(query("a&b", &Goal::New, size), "cols=80&rows=24&profile=a%26b");
        let known = query("a&b", &Goal::Known(&shell), size);
        assert_eq!(known, format!("cols=80&rows=24&profile=a%26b&attach={TOKEN}"));
        assert_eq!(
            query("work", &Goal::End(&shell), size),
            format!("profile=work&attach={TOKEN}&action=close")
        );
    }

    /// Runs the app's side against a machine that does `act`.
    fn with_machine<T: Send + 'static>(
        to_send: Vec<Out>,
        act: impl FnOnce(&mut WebSocket<std::net::TcpStream>) -> T + Send + 'static,
    ) -> (Closed, std::sync::Arc<Shared>, T) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("ws://{}", listener.local_addr().unwrap());
        let machine = thread::spawn(move || {
            let answer = |_: &Request, answer: Response| -> Result<_, ErrorResponse> { Ok(answer) };
            let mut socket = accept_hdr(listener.accept().unwrap().0, answer).unwrap();
            act(&mut socket)
        });
        let shared = Shared::new(Screen::new(Size::new(20, 4), Own::default()));
        let closed = futures::executor::block_on(async {
            let (socket, _) = connect_async_with_config(address, None).await.unwrap();
            let (out, outgoing) = async_channel::unbounded();
            to_send.into_iter().for_each(|it| out.try_send(it).unwrap());
            let (opened, _shell) = oneshot::channel();
            let (changed, _changes) = async_channel::bounded(1);
            let of = (session(), ProfileId::new("work"));
            follow(socket, of, &shared, outgoing, opened, changed).await
        });
        (closed, shared, machine.join().unwrap())
    }

    fn text(socket: &mut WebSocket<std::net::TcpStream>) -> String {
        loop {
            match socket.read().unwrap() {
                Message::Text(text) => return text.to_string(),
                Message::Binary(bytes) => return String::from_utf8(bytes.to_vec()).unwrap(),
                _ => {}
            }
        }
    }

    fn end(socket: &mut WebSocket<std::net::TcpStream>) {
        let frame = CloseFrame { code: CloseCode::from(4410), reason: "Process exited".into() };
        socket.close(Some(frame)).unwrap();
        while socket.read().is_ok() {}
    }

    fn meta(rest: &str) -> Message {
        Message::text(format!(r#"{META}{{"terminalId":"{TOKEN}"{rest}}}"#))
    }

    fn first_row(shared: &Shared) -> String {
        shared.lock().frame().rows[0]
            .iter()
            .map(|run| run.text.as_str())
            .collect::<String>()
            .trim_end()
            .into()
    }

    #[test]
    fn talks_to_a_shell() {
        let keys = vec![Out::Keys(b"ls\r".to_vec())];
        let (closed, shared, heard) = with_machine(keys, |socket| {
            socket.send(meta("")).unwrap();
            // A new shell can ask at once, and gets its answer.
            socket.send(Message::binary(b"$ \x1b[6n".to_vec())).unwrap();
            let mut heard = [text(socket), text(socket), text(socket)];
            heard.sort();
            socket.send(Message::binary(Vec::new())).unwrap();
            socket.send(Message::binary(b"ls".to_vec())).unwrap();
            end(socket);
            heard
        });
        assert_eq!(closed, self::closed(4410, "Process exited"));
        assert_eq!(heard, ["\x1b[1;3R", "\x1b[RESIZE:20;4]", "ls\r"]);
        assert_eq!(first_row(&shared), "$ ls");
    }

    #[test]
    fn comes_back_to_a_shell() {
        let (_, shared, heard) = with_machine(Vec::new(), |socket| {
            socket.send(meta(r#","reconnected":true,"truncated":true"#)).unwrap();
            // The program had the answer to this one already.
            socket.send(Message::binary(b"kept \x1b[6n\x1b[c".to_vec())).unwrap();
            let sizes = [text(socket), text(socket)];
            socket.send(Message::binary(b"new \x1b[6n".to_vec())).unwrap();
            let answer = text(socket);
            end(socket);
            (sizes, answer)
        });
        assert_eq!(heard.0, ["\x1b[RESIZE:20;3]", "\x1b[RESIZE:20;4]"]);
        assert_eq!(heard.1, "\x1b[1;10R");
        assert_eq!(first_row(&shared), "kept new");
    }

    #[test]
    fn shows_why_there_is_no_shell() {
        let (closed, shared, ()) = with_machine(Vec::new(), |socket| {
            socket.send(Message::text("\r\x1b[31mNo terminal\x1b[0m\r\n\x1b[6n")).unwrap();
            socket.close(Some(CloseFrame { code: CloseCode::from(1011), reason: "".into() })).unwrap();
            // Nothing is answered.
            while let Ok(message) = socket.read() {
                assert!(message.is_close() || message.is_ping());
            }
        });
        assert_eq!(
            (after(&closed, false), first_row(&shared).as_str()),
            (Next::Stop(End::Broken), "No terminal")
        );
    }
}
