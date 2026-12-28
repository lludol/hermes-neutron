//! Sends the user's message to a group. Each agent that answers costs money, so a message must never arrive
//! twice: it has an id that Hermes takes only once, and only the user sends it again, with the same id.

use super::{
    RoomView,
    outbox::{Answer, Outbox, Stage},
    state::Route,
};
use crate::{
    ago::now,
    attachment::{self, Attachment, Read, from_paths, readable_size},
    chat::Status,
    gateway::{self, Gateway, Refusal},
    groups::{Saving, reason, setup::Calls},
    ids::EventId,
    voice::Dictates,
};
use anyhow::{Context as _, Error, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use futures::{FutureExt, future::join_all, select_biased};
use gpui::{AppContext, AsyncApp, ClipboardItem, Context, Window};
use serde_json::{Value, json};
use std::time::Duration;

/// What Hermes takes with one message.
const MAX_FILES: usize = 8;
const MAX_FILE: usize = 15_000_000;
const MAX_ALL: usize = 25_000_000;
const MAX_TEXT: usize = 64 * 1024;

/// A permission to ask an agent of another machine is renewed after this time. It works for a day.
const OLD_SEAT: f64 = 20. * 3600.;

/// How long a message waits for that at most.
const SEAT_TIME: Duration = Duration::from_secs(45);

/// After a failure, the permission isn't renewed again for this time.
const SEAT_PAUSE: f64 = 5. * 60.;

/// Whether the permission to ask an agent is renewed before a message goes out. That is only for one that
/// joined already: a first permission needs a click of the user for this agent. If it can't be reached,
/// Hermes tries that itself with the next turn. Of one that joined over a saved machine (`has_link`), Hermes renews
/// the permission, and says so if only the user can.
fn is_due(route: Route, has_link: bool, seated_at: f64, renewal: Option<Option<f64>>, now: f64) -> bool {
    let is_spent = match route {
        Route::Ready => now - seated_at > OLD_SEAT,
        Route::Expired => true,
        Route::Missing | Route::Unreachable => false,
    };
    is_spent
        && !has_link
        && match renewal {
            None => true,
            // It goes on.
            Some(None) => false,
            Some(Some(failed_at)) => now - failed_at > SEAT_PAUSE,
        }
}

/// Whether Hermes surely doesn't have a message after this error.
fn is_refused(error: &Error) -> bool {
    let is_refusal = |refusal: &Refusal| {
        refusal.data["admitted"] == false
            // These come before Hermes looks at the message.
            || matches!(refusal.message.as_str(), "permission_denied" | "profile_mismatch")
    };
    gateway::is_unknown(error) || error.downcast_ref::<Refusal>().is_some_and(is_refusal)
}

impl RoomView {
    /// Why the user can't send anything.
    pub(super) fn is_ready(&self, cx: &gpui::App) -> bool {
        let is_free = self.sending(cx).is_none() && self.attaching == 0;
        let is_free = is_free && self.blocker(cx).is_none();
        self.is_live() && self.state.status.is_some() && is_free
    }

    /// Why the group takes no message now, although it is there.
    pub(super) fn blocker(&self, cx: &gpui::App) -> Option<&'static str> {
        self.groups.read(cx).blocker(&self.key, self.room.as_ref())
    }

    /// The thread that a message goes on with now. Agents only see what is new in a thread, so the talk stays
    /// in one. While they work in it, a message there would throw their answers away, so it starts another one.
    pub(super) fn thread(&self) -> Option<&str> {
        self.log.thread().filter(|_| self.status() == Status::Idle)
    }

    pub(super) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_by_enter(false, window, cx) {
            return;
        }
        // An `@` that only the button wrote isn't a part of the message.
        self.leave_picker(window, cx);
        let text = self.composer.read(cx).value().trim().to_owned();
        if !self.is_ready(cx) || text.is_empty() && self.attachments.is_empty() {
            return;
        }
        if text.len() > MAX_TEXT {
            self.act_error = Some("This message is too long for a group.".into());
            return cx.notify();
        }
        self.composer.update(cx, |composer, cx| composer.set_value("", window, cx));
        let event = EventId::new(uuid::Uuid::new_v4().to_string());
        let thread = self.thread().unwrap_or(&event);
        let payload = json!({"text": text, "thread_id": thread});
        let (after, files) = (self.log.cursor(), std::mem::take(&mut self.attachments));
        let start = |outbox: &mut Outbox| outbox.start(self.to_ref(), &event, payload, after, files.clone());
        let ((), saving) = self.groups.update(cx, |groups, cx| groups.keep_outbox(&self.key.id, start, cx));
        self.send(event, files, saving, cx);
    }

    /// Sends the same message once more. If Hermes has it already, nothing happens there.
    pub(super) fn send_again(&mut self, cx: &mut Context<Self>) {
        let Some(event) = self.sending(cx).map(|it| it.unsent.event.clone()).filter(|_| self.is_live())
        else {
            return;
        };
        let id = self.key.id.clone();
        let again = |outbox: &mut Outbox| outbox.again(&id);
        let (files, saving) = self.groups.update(cx, |groups, cx| groups.keep_outbox(&id, again, cx));
        if let Some(files) = files {
            self.send(event, files, saving, cx);
        }
    }

    /// Whether a message can go back to the user. If it may have arrived, the log has to say first that it
    /// didn't.
    pub(super) fn can_give_up(&self, cx: &gpui::App) -> bool {
        self.sending(cx).is_some_and(|message| match message.stage {
            Stage::Unknown => self.gone.is_some() || self.is_live() && message.can_be_taken(&self.log),
            _ => message.can_be_taken(&self.log),
        })
    }

    /// Forgets a message that didn't arrive. Its words go back to the user.
    pub(super) fn give_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_give_up(cx) {
            return;
        }
        let id = self.key.id.clone();
        let taken = self.groups.update(cx, |groups, cx| groups.change_outbox(&id, |it| it.take(&id), cx));
        let Some(message) = taken else { return };
        self.give_back(message.text(), window, cx);
        if message.unsent.is_held {
            self.attachments.extend(message.files);
        }
        self.update_items(cx);
        cx.notify();
    }

    fn give_back(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let new = self.composer.read(cx).value();
        let words =
            [text, new.trim()].into_iter().filter(|it| !it.is_empty()).collect::<Vec<_>>().join("\n\n");
        self.composer.update(cx, |composer, cx| composer.set_value(words, window, cx));
    }

    /// Sends the message that is in the outbox, once it is on the disk and Hermes has its files.
    fn send(&mut self, event: EventId, files: Vec<Attachment>, saving: Saving, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.act_error = None;
        self.update_items(cx);
        self.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        let seats = self.renew_seats(cx);
        let (groups, room) = (self.groups.clone(), self.params(json!({})));
        let id = self.key.id.clone();
        cx.spawn(async move |this, cx| {
            // It is sent even if the user closes the tab meanwhile.
            let app = cx.clone();
            let ready = async {
                seats.await;
                upload(&gateway, &room, &files, &app).await
            };
            let go = |uploaded| {
                let go = |outbox: &mut Outbox| outbox.go(&id, &event, uploaded, now());
                let (payload, saving) = groups.update(cx, |groups, cx| groups.keep_outbox(&id, go, cx));
                Some((payload?, saving))
            };
            let answer = deliver(&gateway, &room, &event, saving, ready, go).await;
            let Some(answer) = answer else { return };
            // If it didn't arrive, it waits there until the user decides, whatever is in view now.
            groups.update(cx, |groups, cx| {
                groups.change_outbox(&id, |outbox| outbox.answer(&id, &event, answer), cx)
            });
            this.update(cx, |this, _| this.ask.try_send(()).ok()).ok();
        })
        .detach();
        cx.notify();
    }

    /// Renews what the room needs to ask agents of other machines, if it is about to run out. The message
    /// doesn't wait long for it, and goes out in any case: the other agents can still answer.
    fn renew_seats(&mut self, cx: &mut Context<Self>) -> impl Future<Output = ()> + use<> {
        let mut renewing = Vec::new();
        if let Some(room) = self.room.clone() {
            let guests = room.members.iter().filter(|member| {
                let Some(peer) = &member.peer else { return false };
                let groups = self.groups.read(cx);
                let (room, id) = (&room.key.id, &member.id);
                let (seated_at, renewal) = (groups.seated_at(room, id), groups.renewal(room, id));
                let has_link = self.state.link(id).is_some();
                is_due(self.state.route(member), has_link, seated_at, renewal, now())
                    && groups.lender(&peer.installation).is_some()
            });
            for member in guests.map(|member| member.id.clone()).collect::<Vec<_>>() {
                let seat = self.groups.update(cx, |groups, cx| groups.renew_seat(room.clone(), &member, cx));
                renewing.push(seat);
            }
        }
        let timer = cx.background_executor().timer(SEAT_TIME);
        async move {
            if !renewing.is_empty() {
                // If it fails, the room says so.
                select_biased! {
                    _ = join_all(renewing).fuse() => {}
                    _ = timer.fuse() => {}
                }
            }
        }
    }

    pub(super) fn pick_files(&mut self, cx: &mut Context<Self>) {
        let paths = attachment::pick(cx);
        cx.spawn(async move |this, cx| {
            let paths = paths.await;
            this.update(cx, |this, cx| match paths {
                Ok(Some(paths)) => this.attach(from_paths(paths), cx),
                Ok(None) => {}
                Err(error) => {
                    this.act_error = Some(error);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether the agents can get files. Those of other machines can't, and then Hermes lets their turns fail.
    pub(super) fn takes_files(&self) -> bool {
        self.room.as_ref().is_some_and(|room| !room.has_peers())
    }

    /// Takes images and files from the clipboard. If there are none, the composer pastes the text.
    pub(super) fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let read = attachment::from_clipboard(item);
        let has_files = read.is_some();
        read.into_iter().for_each(|read| self.attach(read, cx));
        has_files
    }

    pub(super) fn attach(&mut self, read: Read, cx: &mut Context<Self>) {
        self.act_error = None;
        cx.notify();
        if !self.takes_files() {
            self.act_error = Some("Agents of other machines can't get files.".into());
            return;
        }
        self.attaching += 1;
        cx.spawn(async move |this, cx| {
            let results = cx.background_spawn(async move { read() }).await;
            this.update(cx, |this, cx| {
                this.attaching -= 1;
                for result in results {
                    let sizes: Vec<_> = this.attachments.iter().map(|it| it.bytes.len()).collect();
                    match result.and_then(|file| check(&file.name, file.bytes.len(), &sizes).map(|()| file)) {
                        Ok(attachment) => this.attachments.push(attachment),
                        Err(error) => this.act_error = Some(format!("{error:#}").into()),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Sends a message, unless it couldn't be saved. `saving` is about its words, which are on the disk before the wait until
/// it is `ready`, with the files that Hermes has then. `go` gives what to send, and saves that it may have arrived, so that
/// the app knows it after a crash. There is no answer if it isn't to be sent any more.
async fn deliver(
    gateway: &impl Calls,
    room: &Value,
    event: &EventId,
    saving: Saving,
    ready: impl Future<Output = Result<Vec<Value>>>,
    go: impl FnOnce(Vec<Value>) -> Option<(Value, Saving)>,
) -> Option<Answer> {
    let unsaved =
        |why| Some(Answer::Refused(format!("Can't save the message on this computer: {why}.").into()));
    if let Err(why) = saving.await {
        return unsaved(why);
    }
    let uploaded = match ready.await {
        Ok(uploaded) => uploaded,
        // Without its files, the message wasn't sent at all.
        Err(error) => return Some(Answer::Refused(reason(&error).into())),
    };
    let (payload, saving) = go(uploaded)?;
    if let Err(why) = saving.await {
        return unsaved(why);
    }
    let mut params = room.clone();
    params["event_id"] = (**event).into();
    params["payload"] = payload;
    Some(match gateway.call("groups.send", params).await {
        Ok(answer) => Answer::Arrived(answer["event"]["seq"].as_u64()),
        Err(error) if is_refused(&error) => Answer::Refused(reason(&error).into()),
        Err(_) => Answer::Unknown,
    })
}

/// Whether a file can go with others in one message.
fn check(name: &str, size: usize, others: &[usize]) -> Result<()> {
    if size > MAX_FILE {
        bail!("{name} is larger than {}.", readable_size(MAX_FILE));
    }
    if others.len() >= MAX_FILES {
        bail!("A message to a group has at most {MAX_FILES} files.");
    }
    if others.iter().sum::<usize>() + size > MAX_ALL {
        bail!("The files of a message can have {} together.", readable_size(MAX_ALL));
    }
    Ok(())
}

/// Hands the files to Hermes. They belong to nothing until the message names them.
async fn upload(gateway: &Gateway, room: &Value, files: &[Attachment], cx: &AsyncApp) -> Result<Vec<Value>> {
    let mut uploaded = Vec::new();
    for file in files {
        let is_pdf = file.bytes.starts_with(b"%PDF-");
        let (kind, mime) = match file.image_type {
            Some(mime) => ("image", mime),
            None if is_pdf => ("pdf", "application/pdf"),
            None => ("file", "application/octet-stream"),
        };
        let mut params = room.clone();
        params["upload_id"] = uuid::Uuid::new_v4().to_string().into();
        params["kind"] = kind.into();
        params["name"] = file.name.as_str().into();
        params["mime"] = mime.into();
        let bytes = file.bytes.clone();
        let data = cx.background_spawn(async move { BASE64_STANDARD.encode(bytes.as_slice()) });
        params["data_base64"] = data.await.into();
        let answer = gateway.transfer("groups.attachment.upload", params).await?;
        let id = answer["attachment_id"].as_str().context("Hermes didn't take the file.")?;
        uploaded.push(json!({
            "attachment_id": id, "kind": answer["kind"], "name": answer["name"], "size": answer["size"],
            "mime": answer["mime"],
        }));
    }
    Ok(uploaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{groups::Unfinished, store};
    use futures::executor::block_on;
    use std::{cell::RefCell, fs, path::PathBuf};

    const ROOM: &str = "room-1";

    /// An outbox with a message, on a disk that can fail, and a Hermes that takes all.
    struct Kit {
        root: PathBuf,
        outbox: RefCell<Outbox>,
        /// What the disk had of the message each time that Hermes got it.
        sent: RefCell<Vec<Value>>,
    }

    impl Calls for Kit {
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            assert_eq!((method, &params["event_id"]), ("groups.send", &json!("a")));
            self.sent.borrow_mut().push(self.saved());
            Ok(json!({"event": {"seq": 6}}))
        }
    }

    impl Drop for Kit {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).ok();
        }
    }

    impl Kit {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(root.join("state")).unwrap();
            Self { root, outbox: RefCell::default(), sent: RefCell::default() }
        }

        /// Puts a file in the place of the folder, or the folder back.
        async fn set_disk(&self, works: bool) {
            // What was to be saved before that has its result already.
            store::finish().await;
            let (state, aside) = (self.root.join("state"), self.root.join("aside"));
            if works {
                fs::remove_file(&state).unwrap();
                fs::rename(aside, state).unwrap();
            } else {
                fs::rename(&state, aside).unwrap();
                fs::write(state, "").unwrap();
            }
        }

        fn saved(&self) -> Value {
            let text = fs::read(self.root.join("state/groups.json"));
            let text = text.or_else(|_| fs::read(self.root.join("aside/groups.json"))).unwrap_or_default();
            serde_json::from_slice::<Value>(&text).unwrap_or_default()["unsent"][ROOM].clone()
        }

        fn save(&self) -> Saving {
            let all = json!({"unsent": self.outbox.borrow().saved()}).to_string();
            let file = Some(self.root.join("state/groups.json"));
            Box::pin(store::save_unfinished_groups(file, Unfinished::read(all.as_bytes()).0))
        }

        /// The user sends a message with a file.
        fn start(&self) -> Saving {
            let room = json!({"room": {"machine": "m", "profile": "p", "id": ROOM}, "title": "A group"});
            let file = Attachment::new("a.txt".into(), vec![1], None).unwrap();
            let (room, payload) = (serde_json::from_value(room).unwrap(), json!({"text": "Hi"}));
            self.outbox.borrow_mut().start(room, &"a".into(), payload, 5, vec![file]);
            self.save()
        }

        fn again(&self) -> Saving {
            assert_eq!(self.outbox.borrow_mut().again(&ROOM.into()).unwrap().len(), 1, "the file is lost");
            self.save()
        }

        /// The disk still works while the file goes to Hermes only if it `stays`.
        async fn deliver(&self, saving: Saving, stays: bool) {
            let ready = async {
                if !stays {
                    self.set_disk(false).await;
                }
                Ok(vec![json!({"attachment_id": "f"})])
            };
            let go = |files| {
                let payload = self.outbox.borrow_mut().go(&ROOM.into(), &"a".into(), files, 1000.)?;
                Some((payload, self.save()))
            };
            let answer = deliver(self, &json!({}), &"a".into(), saving, ready, go).await.unwrap();
            self.outbox.borrow_mut().answer(&ROOM.into(), &"a".into(), answer);
        }

        /// The words and the file are with the user, who knows why.
        fn assert_unsent(&self) {
            let outbox = self.outbox.borrow();
            let message = outbox.get(&ROOM.into()).unwrap();
            assert_eq!((message.stage, message.text(), self.sent.borrow().len()), (Stage::Unsent, "Hi", 0));
            assert!(message.is_whole() && message.unsent.payload["attachments"].is_null());
            let why = message.why.clone().unwrap();
            assert!(why.starts_with("Can't save the message on this computer: "), "{why}");
        }
    }

    #[test]
    fn a_message_that_could_not_be_saved_is_not_sent() {
        let kit = Kit::new();
        block_on(async {
            kit.set_disk(false).await;
            kit.deliver(kit.start(), true).await;
            kit.assert_unsent();
            // In memory, nothing is new when the user tries again. That proves nothing about the disk.
            kit.deliver(kit.again(), true).await;
            kit.assert_unsent();
            kit.set_disk(true).await;
            kit.deliver(kit.again(), true).await;
            assert_eq!(kit.sent.borrow().len(), 1);
            assert_eq!(
                (&kit.sent.borrow()[0]["event"], &kit.sent.borrow()[0]["is_held"]),
                (&json!("a"), &json!(false))
            );
        });
    }

    #[test]
    fn a_message_does_not_go_out_if_the_disk_fails_while_it_waits() {
        let kit = Kit::new();
        block_on(async {
            kit.deliver(kit.start(), false).await;
            kit.assert_unsent();
            assert_eq!(kit.saved()["is_held"], true, "it can't have arrived, also after a restart");
            kit.set_disk(true).await;
            kit.deliver(kit.again(), true).await;
            assert_eq!(kit.sent.borrow().len(), 1);
        });
    }

    #[test]
    fn only_the_save_of_the_message_itself_counts() {
        let kit = Kit::new();
        block_on(async {
            kit.set_disk(false).await;
            let failed = kit.start();
            kit.set_disk(true).await;
            assert_eq!(kit.save().await, Ok(()));
            kit.deliver(failed, true).await;
            kit.assert_unsent();
            // The other way round, a later one that fails takes nothing off the disk.
            let saved = kit.again();
            kit.set_disk(false).await;
            assert!(kit.save().await.is_err());
            kit.set_disk(true).await;
            kit.deliver(saved, true).await;
            assert_eq!(kit.sent.borrow().len(), 1);
        });
    }

    #[test]
    fn knows_when_a_message_surely_did_not_arrive() {
        let refusal = |code, message: &str, data| Refusal { code, message: message.into(), data }.into();
        assert!(is_refused(&refusal(4001, "invalid_params", json!({"admitted": false}))));
        assert!(is_refused(&refusal(-32601, "unknown method", Value::Null)));
        // Hermes may have stored it before this went wrong.
        assert!(!is_refused(&refusal(5001, "storage_unavailable", Value::Null)));
        assert!(!is_refused(&refusal(4001, "invalid_params", Value::Null)));
        assert!(!is_refused(&anyhow::anyhow!("The connection to Hermes was lost.")));
    }

    #[test]
    fn gives_no_permission_that_nobody_asked_for() {
        let now = 1_000_000.;
        let is_due = |route, seated_at, renewal, now| is_due(route, false, seated_at, renewal, now);
        let long_ago = now - OLD_SEAT - 1.;
        for seated_at in [0., long_ago, now - 60.] {
            assert!(!is_due(Route::Missing, seated_at, None, now), "it never joined");
            assert!(!is_due(Route::Unreachable, seated_at, None, now), "each message would wait for it");
        }
        assert!(is_due(Route::Ready, long_ago, None, now) && !is_due(Route::Ready, now - 60., None, now));
        assert!(is_due(Route::Expired, now - 60., None, now));
        // It isn't tried again and again.
        assert!(!is_due(Route::Expired, 0., Some(None), now));
        assert!(!is_due(Route::Expired, 0., Some(Some(now - 60.)), now));
        assert!(is_due(Route::Expired, 0., Some(Some(now - SEAT_PAUSE - 1.)), now));
        // Hermes keeps the permission of one that joined over a saved machine.
        for route in [Route::Ready, Route::Missing, Route::Expired, Route::Unreachable] {
            for seated_at in [0., long_ago, now] {
                assert!(!super::is_due(route, true, seated_at, None, now), "{route:?}");
            }
        }
    }

    #[test]
    fn checks_the_files_of_a_message() {
        assert!(check("a", 5, &[1; 7]).is_ok());
        assert!(check("a", 5, &[1; 8]).is_err());
        assert!(check("a", MAX_FILE + 1, &[]).is_err());
        assert!(check("a", MAX_FILE, &[MAX_FILE]).is_err());
    }
}
