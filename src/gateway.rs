//! The live connection to the Hermes gateway: JSON-RPC over one WebSocket.

use crate::{
    device,
    ids::{ChatId, ProfileId, RequestId},
    transcript::{Event, REQUEST},
};
use anyhow::{Context, Result, anyhow, bail};
use async_channel::{Receiver, Sender};
use async_io::Timer;
use async_tungstenite::{
    smol::connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use futures::{FutureExt, StreamExt, channel::oneshot, select_biased};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

const PING: Duration = Duration::from_secs(15);
/// The gateway answers each ping, so a longer silence means that the connection is gone.
const MAX_SILENCE: Duration = Duration::from_secs(45);
const TIMEOUT: Duration = Duration::from_secs(60);
/// Calls that carry a file take longer.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);
/// Hermes gives itself four minutes to sign in to another machine and to add an agent of it.
const REACH_TIMEOUT: Duration = Duration::from_secs(250);
/// Hermes gives itself ten minutes to sum up a chat, and the official app waits as long as this.
const WORK_TIMEOUT: Duration = Duration::from_secs(660);

/// The code of the gateway for a method that it doesn't know.
const UNKNOWN_METHOD: i64 = -32601;

/// The gateway's answer to a call that it doesn't do.
#[derive(Debug)]
pub struct Refusal {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

impl Refusal {
    /// Whether Hermes is too old for the call.
    pub fn is_unknown_method(&self) -> bool {
        self.code == UNKNOWN_METHOD
    }

    /// Whether Hermes surely did nothing of it. If its disk or something in it fails, it may have been done.
    pub fn is_sure(&self) -> bool {
        matches!(self.code, 0 | 4000..5000 | -32602 | UNKNOWN_METHOD) && self.message != "storage_unavailable"
    }

    /// Whether a chat can't be opened later either. While Hermes starts or ends, it gives other reasons.
    pub fn is_final(&self) -> bool {
        self.is_unknown_method()
            || matches!(self.message.as_str(), "not_found" | "permission_denied" | "profile_mismatch")
    }

    /// Whether Hermes doesn't have what the call names.
    pub fn is_not_found(&self) -> bool {
        self.message == "not_found"
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

/// Two are equal if they are the same connection.
impl PartialEq for Gateway {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

type Answer = oneshot::Sender<Result<Value>>;

/// Whether the chats of a connection can use this computer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Offer {
    /// Hermes can't do it.
    TooOld,
    /// Hermes doesn't know the computer.
    Missing,
    Made,
}

/// Calls the gateway. The connection ends when its driver does.
pub struct Gateway {
    outgoing: Sender<String>,
    waiting: Arc<Mutex<HashMap<u64, Answer>>>,
    next_id: AtomicU64,
    /// With the number of the last change, since an older one may end later.
    offer: Mutex<(u64, Offer)>,
    /// The chats whose events come, by profile and session.
    followed: Mutex<HashMap<(ProfileId, ChatId), Followed>>,
    /// Hermes refused a message only because it was a reply to another one.
    lacks_replies: AtomicBool,
    /// What Hermes wants from this computer over this connection, and has no answer to yet.
    owed: Owed,
    events: Receiver<Event>,
}

/// Requests, by their ids.
type Owed = Arc<Mutex<HashSet<String>>>;

#[derive(Default)]
struct Followed {
    /// How many parts of the app need the events.
    count: usize,
    /// What Hermes calls it.
    id: Option<String>,
    /// How many of them ask Hermes for it now.
    asking: usize,
}

/// Lets a chat's events come, and messages go there, until the last one for the chat is dropped. Hermes has only
/// one for each chat and connection, and gives the same again if the chat is read again. So an earlier one must
/// not end it. Hermes can also answer with another name for the chat than the one it was asked for, so none ends
/// while Hermes is asked for any.
pub struct Subscription {
    gateway: Arc<Gateway>,
    chat: (ProfileId, ChatId),
    is_asking: bool,
}

impl Subscription {
    /// Keeps what the chat has already, while Hermes is asked for it again.
    pub fn ask(gateway: &Arc<Gateway>, session: &ChatId, profile: &ProfileId) -> Self {
        Self::add(gateway, session, profile, None)
    }

    fn add(gateway: &Arc<Gateway>, session: &ChatId, profile: &ProfileId, id: Option<&str>) -> Self {
        let (chat, is_asking) = ((profile.clone(), session.clone()), id.is_none());
        let mut chats = gateway.followed();
        let followed = chats.entry(chat.clone()).or_default();
        followed.count += 1;
        followed.asking += usize::from(is_asking);
        if let Some(id) = id {
            followed.id = Some(id.to_owned());
        }
        Self { gateway: gateway.clone(), chat, is_asking }
    }

    /// Takes the subscription that a chat's snapshot came with.
    pub fn new(gateway: &Arc<Gateway>, snapshot: &Value, profile: &ProfileId) -> Option<Self> {
        let id = snapshot["subscription_id"].as_str()?;
        let session = ChatId::new(snapshot["session_id"].as_str().unwrap_or_default());
        Some(Self::add(gateway, &session, profile, Some(id)))
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // Hermes is told before anybody can ask for the chat again, or else it would end the new one.
        let mut followed = self.gateway.followed();
        if let Some(chat) = followed.get_mut(&self.chat) {
            chat.count -= 1;
            chat.asking -= usize::from(self.is_asking);
        }
        if followed.values().any(|it| it.asking > 0) {
            return;
        }
        for ((profile, session), chat) in followed.extract_if(|_, it| it.count == 0) {
            if let Some(id) = chat.id {
                let params = json!({"session_id": session, "profile": profile, "subscription_id": id});
                self.gateway.tell("session.detach", params);
            }
        }
    }
}

/// Connects to a `wss` address. The returned future drives the connection until it ends, which also ends
/// the events.
pub async fn connect(
    url: &str,
) -> Result<(Arc<Gateway>, Receiver<Event>, impl Future<Output = ()> + Send + use<>)> {
    // The address holds a login ticket, so errors must not repeat it.
    // Hermes sends each answer in one frame, and a long chat that is saved as a file is more than the 16 MB
    // that a frame may be by default.
    let limit = WebSocketConfig::default().max_frame_size(Some(64 << 20));
    let handshake = connect_async_with_config(url.to_owned(), Some(limit)).fuse();
    let mut timeout = FutureExt::fuse(Timer::after(TIMEOUT));
    futures::pin_mut!(handshake);
    let (mut socket, _) = select_biased! {
        result = handshake => result.context("Can't connect to Hermes.")?,
        _ = timeout => bail!("Hermes doesn't answer."),
    };
    let (outgoing, to_send) = async_channel::unbounded::<String>();
    let (events, receiver) = async_channel::unbounded();
    let waiting = Arc::new(Mutex::new(HashMap::new()));
    let owed = Owed::default();
    let gateway = Arc::new(Gateway {
        outgoing,
        waiting: waiting.clone(),
        next_id: AtomicU64::new(1),
        offer: Mutex::new((0, Offer::TooOld)),
        followed: Mutex::default(),
        lacks_replies: AtomicBool::new(false),
        owed: owed.clone(),
        events: receiver.clone(),
    });

    let driver = async move {
        let mut last_heard = Instant::now();
        let mut last_ping = Instant::now();
        loop {
            let mut tick = FutureExt::fuse(Timer::at(last_ping + PING));
            let message = select_biased! {
                message = socket.next().fuse() => match message {
                    Some(Ok(Message::Text(text))) => {
                        last_heard = Instant::now();
                        if let Ok(frame) = serde_json::from_str(&text) {
                            receive(frame, &waiting, &owed, &events);
                        }
                        continue;
                    }
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                },
                text = to_send.recv().fuse() => match text {
                    Ok(text) => text,
                    Err(_) => break,
                },
                _ = tick => {
                    if last_heard.elapsed() > MAX_SILENCE {
                        break;
                    }
                    last_ping = Instant::now();
                    // Zero is no call's id, so nothing waits for the answer.
                    json!({"jsonrpc": "2.0", "id": 0, "method": "gateway.ping", "params": {}}).to_string()
                }
            };
            let start = Instant::now();
            if socket.send(Message::text(message)).await.is_err() {
                break;
            }
            // Nothing is read while a large message goes out, so that time is no silence.
            last_heard += start.elapsed();
        }
        to_send.close();
        // Dropping the senders fails the calls that still wait.
        waiting.lock().unwrap_or_else(PoisonError::into_inner).clear();
        socket.close(None).await.ok();
    };
    Ok((gateway, receiver, driver))
}

/// Whether Hermes is too old for a call.
pub fn is_unknown(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refusal>().is_some_and(Refusal::is_unknown_method)
}

/// Whether Hermes surely did nothing.
pub fn is_refused(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refusal>().is_some_and(Refusal::is_sure)
}

fn receive(frame: Value, waiting: &Mutex<HashMap<u64, Answer>>, owed: &Owed, events: &Sender<Event>) {
    let owed = || owed.lock().unwrap_or_else(PoisonError::into_inner);
    if frame["method"] == "event" {
        let event = Event::parse(&frame["params"]);
        if event.kind == "request.cancel" {
            owed().remove(event.payload["id"].as_str().unwrap_or_default());
        }
        events.try_send(event).ok();
        return;
    }
    if let (Some(id), Some(_)) = (frame["id"].as_str(), frame["method"].as_str()) {
        // Hermes asks for something itself, such as a password.
        let session_id = ChatId::new(frame["params"]["session_id"].as_str().unwrap_or_default());
        let kind = REQUEST.to_owned();
        if !id.is_empty() {
            if device::is_request(&frame) {
                owed().insert(id.to_owned());
            }
            events.try_send(Event { kind, session_id, payload: frame, ..Event::default() }).ok();
        }
        return;
    }
    let answer = frame["id"]
        .as_u64()
        .and_then(|id| waiting.lock().unwrap_or_else(PoisonError::into_inner).remove(&id));
    if let Some(answer) = answer {
        let result = match &frame["error"] {
            Value::Null => Ok(frame["result"].clone()),
            error => Err(Refusal {
                code: error["code"].as_i64().unwrap_or(0),
                message: error["message"].as_str().unwrap_or("Hermes refused the request.").to_owned(),
                data: error["data"].clone(),
            }
            .into()),
        };
        answer.send(result).ok();
    }
}

impl Gateway {
    fn followed(&self) -> MutexGuard<'_, HashMap<(ProfileId, ChatId), Followed>> {
        self.followed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether Hermes knows replies to one message, as long as it didn't show that it doesn't.
    pub fn has_replies(&self) -> bool {
        !self.lacks_replies.load(Ordering::Relaxed)
    }

    pub fn takes_no_replies(&self) {
        self.lacks_replies.store(true, Ordering::Relaxed);
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_within(TIMEOUT, method, params).await
    }

    /// Makes a call whose answer doesn't matter.
    pub fn tell(&self, method: &str, params: Value) {
        // Zero is no call's id, so nothing waits for the answer.
        let request = json!({"jsonrpc": "2.0", "id": 0, "method": method, "params": params});
        self.outgoing.try_send(request.to_string()).ok();
    }

    /// Answers a request of Hermes. The value may be a password, so it must not get into an error.
    pub fn respond(&self, id: &RequestId, value: &str) {
        let answer = json!({"jsonrpc": "2.0", "id": id, "result": {"value": value}});
        self.outgoing.try_send(answer.to_string()).ok();
    }

    /// Answers a request that is about this computer.
    pub fn settle(&self, id: &RequestId, result: Result<Value, device::Refusal>) {
        let answer = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(refusal) => {
                let error = json!({"code": refusal.code(), "message": refusal.message()});
                json!({"jsonrpc": "2.0", "id": id, "error": error})
            }
        };
        self.outgoing.try_send(answer.to_string()).ok();
        self.owed.lock().unwrap_or_else(PoisonError::into_inner).remove(&**id);
    }

    /// Whether neither the app waits for an answer of Hermes, nor Hermes for one of this computer.
    pub fn is_quiet(&self) -> bool {
        self.waiting().is_empty() && self.owed.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
    }

    /// Ends the connection. What was said before still goes out.
    pub fn close(&self) {
        self.outgoing.close();
        self.events.close();
    }

    pub fn is_closed(&self) -> bool {
        self.events.is_closed()
    }

    pub fn offer(&self) -> Offer {
        self.offer.lock().unwrap_or_else(PoisonError::into_inner).1
    }

    /// Starts a change of what Hermes knows, and returns its number. Until it ends, Hermes knows nothing.
    pub fn change_offer(&self) -> u64 {
        let mut offer = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        *offer = (offer.0 + 1, Offer::Missing);
        offer.0
    }

    pub fn is_latest(&self, change: u64) -> bool {
        self.offer.lock().unwrap_or_else(PoisonError::into_inner).0 == change
    }

    /// Hermes knows the computer, unless something else was said since.
    pub fn offer_made(&self, change: u64) {
        let mut offer = self.offer.lock().unwrap_or_else(PoisonError::into_inner);
        if offer.0 == change {
            offer.1 = Offer::Made;
        }
    }

    /// Like `call`, for parameters that hold a file.
    pub async fn transfer(&self, method: &str, params: Value) -> Result<Value> {
        self.call_within(TRANSFER_TIMEOUT, method, params).await
    }

    /// Like `call`, for what a model has to work for.
    pub async fn work(&self, method: &str, params: Value) -> Result<Value> {
        self.call_within(WORK_TIMEOUT, method, params).await
    }

    /// Like `call`, for what Hermes has to reach other machines for.
    pub async fn reach(&self, method: &str, params: Value) -> Result<Value> {
        self.call_within(REACH_TIMEOUT, method, params).await
    }

    async fn call_within(&self, timeout: Duration, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, answer) = oneshot::channel();
        self.waiting().insert(id, sender);
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if self.outgoing.send(request.to_string()).await.is_err() {
            self.waiting().remove(&id);
            bail!("The connection to Hermes was lost.");
        }
        let mut answer = answer.fuse();
        select_biased! {
            result = answer => result.unwrap_or_else(|_| Err(anyhow!("The connection to Hermes was lost."))),
            _ = FutureExt::fuse(Timer::after(timeout)) => {
                self.waiting().remove(&id);
                Err(anyhow!("Hermes doesn't answer."))
            }
        }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Answer>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_tungstenite::tungstenite::accept;
    use std::{net::TcpListener, thread};

    #[test]
    fn not_every_refusal_means_that_nothing_was_done() {
        let refusal = |code, message: &str| Refusal { code, message: message.into(), data: Value::Null };
        for reason in ["session_busy", "invalid_params", "not_found", "revision_conflict"] {
            assert!(refusal(4001, reason).is_sure(), "{reason}");
        }
        assert!(refusal(UNKNOWN_METHOD, "Method not found").is_sure());
        // Hermes can fail after it has saved the change.
        assert!(
            !refusal(5001, "storage_unavailable").is_sure() && !refusal(-32603, "internal error").is_sure()
        );
        assert!(!refusal(4001, "storage_unavailable").is_sure());
        // A chat that Hermes can't open while it starts or ends can be opened later.
        for reason in ["runtime_draining", "runtime_retired", "storage_unavailable", "session_busy"] {
            assert!(!refusal(4001, reason).is_final(), "{reason}");
        }
        for reason in ["not_found", "permission_denied", "profile_mismatch"] {
            assert!(refusal(4001, reason).is_final(), "{reason}");
        }
    }

    fn gateway() -> (Arc<Gateway>, Receiver<String>) {
        let (outgoing, sent) = async_channel::unbounded();
        let gateway = Gateway {
            outgoing,
            waiting: Arc::default(),
            next_id: AtomicU64::new(1),
            offer: Mutex::new((0, Offer::TooOld)),
            followed: Mutex::default(),
            lacks_replies: AtomicBool::new(false),
            owed: Owed::default(),
            events: async_channel::unbounded().1,
        };
        (Arc::new(gateway), sent)
    }

    /// A connection is only given up for a better one while nobody waits for an answer over it.
    #[test]
    fn a_connection_is_quiet_once_all_is_answered() {
        let (gateway, sent) = gateway();
        let (events, _heard) = async_channel::unbounded();
        let hears = |frame: Value| receive(frame, &gateway.waiting, &gateway.owed, &events);
        let asks = |id: &str, method: &str| hears(json!({"id": id, "method": method, "params": {}}));
        assert!(gateway.is_quiet());
        // A question for the user is asked again over the next connection.
        asks("secret", "secret.request");
        assert!(gateway.is_quiet());
        // One for this computer isn't.
        asks("command", "device.exec");
        asks("grant", "device.authorize");
        assert!(!gateway.is_quiet());
        gateway.settle(&"command".into(), Ok(json!({})));
        assert!(!gateway.is_quiet());
        hears(json!({"method": "event", "params": {"type": "request.cancel", "payload": {"id": "grant"}}}));
        assert!(gateway.is_quiet());

        let mut call = Box::pin(gateway.call("prompt.submit", json!({})));
        assert!(call.as_mut().now_or_never().is_none() && !gateway.is_quiet());
        hears(json!({"id": 1, "result": {}}));
        assert!(gateway.is_quiet() && call.now_or_never().is_some());
        // What isn't waited for still goes out.
        gateway.tell("session.detach", json!({}));
        gateway.close();
        assert!(gateway.is_closed() && sent.len() == 3);
    }

    /// Hermes refuses messages for a chat that isn't followed.
    #[test]
    fn a_chat_that_is_read_again_is_still_followed() {
        let (gateway, sent) = gateway();
        let detached = || {
            let sent: Value = serde_json::from_str(&sent.try_recv().ok()?).unwrap();
            assert_eq!(sent["method"], "session.detach");
            Some(sent["params"]["subscription_id"].as_str().unwrap().to_owned())
        };
        let profile = "default".into();
        let follow = |session: &str, id: &str| {
            let snapshot = json!({"session_id": session, "subscription_id": id});
            Subscription::new(&gateway, &snapshot, &profile)
        };
        let first = follow("a", "1");
        let other = follow("b", "2");
        // Hermes gives the same one again.
        let second = follow("a", "1");
        drop(first);
        assert_eq!(detached(), None);
        // The last one goes while Hermes is asked again.
        let asking = Subscription::ask(&gateway, &"a".into(), &profile);
        drop(second);
        assert_eq!(detached(), None);
        // Hermes had given up on the earlier one.
        let third = follow("a", "3");
        drop(asking);
        assert_eq!(detached(), None);
        drop(third);
        assert_eq!(detached().as_deref(), Some("3"));
        drop(other);
        assert_eq!(detached().as_deref(), Some("2"));
        // Hermes has refused, so there is nothing to end.
        drop(Subscription::ask(&gateway, &"a".into(), &profile));
        assert_eq!(detached(), None);
        // Hermes knows an older name of the chat, and answers with the one of today.
        let first = follow("new", "4");
        let asking = Subscription::ask(&gateway, &"old".into(), &profile);
        drop(first);
        let second = follow("new", "4");
        drop(asking);
        assert_eq!(detached(), None);
        // It refuses, so what nobody needs any more ends now.
        let asking = Subscription::ask(&gateway, &"old".into(), &profile);
        drop(second);
        assert_eq!(detached(), None);
        drop(asking);
        assert_eq!(detached().as_deref(), Some("4"));
        assert!(gateway.followed().is_empty());
    }

    #[test]
    fn only_the_latest_offer_counts() {
        let (gateway, _sent) = gateway();
        assert_eq!(gateway.offer(), Offer::TooOld);
        // On, off and on again, before Hermes answered the first one.
        let [first, _, last] = [(); 3].map(|()| gateway.change_offer());
        gateway.offer_made(first);
        assert!(!gateway.is_latest(first) && gateway.offer() == Offer::Missing);
        gateway.offer_made(last);
        assert!(gateway.is_latest(last) && gateway.offer() == Offer::Made);
    }

    #[test]
    fn calls_and_receives_events() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/api/ws", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut socket = accept(listener.accept().unwrap().0).unwrap();
            let event = json!({"jsonrpc": "2.0", "method": "event",
                "params": {"type": "message.start", "session_id": "s", "seq": 4, "payload": {}}});
            socket.send(Message::text(event.to_string())).unwrap();
            for _ in 0..2 {
                let request: Value = serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap();
                let answer = match request["method"].as_str().unwrap() {
                    "good" => json!({"id": request["id"], "result": request["params"]}),
                    _ => json!({"id": request["id"], "error": {"code": 1, "message": "Nope"}}),
                };
                socket.send(Message::text(answer.to_string())).unwrap();
            }
            let request = json!({"jsonrpc": "2.0", "id": "srq-1", "method": "sudo",
                "params": {"session_id": "s", "command": "ls"}});
            socket.send(Message::text(request.to_string())).unwrap();
            let answer: Value = serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(answer, json!({"jsonrpc": "2.0", "id": "srq-1", "result": {"value": "pw"}}));
            // The third call is never answered.
            socket.read().unwrap();
        });
        futures::executor::block_on(async {
            let (gateway, events, driver) = connect(&url).await.unwrap();
            let calls = async {
                assert_eq!(events.recv().await.unwrap().kind, "message.start");
                assert_eq!(gateway.call("good", json!({"a": 1})).await.unwrap(), json!({"a": 1}));
                assert_eq!(gateway.call("bad", json!({})).await.unwrap_err().to_string(), "Nope");
                let request = events.recv().await.unwrap();
                assert_eq!((request.kind.as_str(), &*request.session_id), (REQUEST, "s"));
                assert_eq!(request.payload["params"]["command"], "ls");
                gateway.respond(&"srq-1".into(), "pw");
                let lost = gateway.call("good", json!({})).await.unwrap_err();
                assert_eq!(lost.to_string(), "The connection to Hermes was lost.");
            };
            futures::join!(driver, calls);
            assert!(events.recv().await.is_err());
        });
        server.join().unwrap();
    }
}
