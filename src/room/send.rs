//! Sends the user's message to a group. Each agent that answers costs money, so a message must never arrive
//! twice: it has an id that Hermes takes only once, and only the user sends it again, with the same id.

use super::{
    RoomView,
    outbox::{Answer, Outbox, Stage},
    state::Route,
};
use crate::{
    ago::now,
    attachment::{Attachment, readable_size},
    chat::Status,
    gateway::{self, Gateway, Refusal},
    groups::reason,
    store,
};
use anyhow::{Context as _, Error, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use futures::{FutureExt, future::join_all, select_biased};
use gpui::{AppContext, AsyncApp, ClipboardEntry, ClipboardItem, Context, PathPromptOptions, Window};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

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
/// Hermes tries that itself with the next turn.
fn is_due(route: Route, seated_at: f64, renewal: Option<Option<f64>>, now: f64) -> bool {
    let is_spent = match route {
        Route::Ready => now - seated_at > OLD_SEAT,
        Route::Expired => true,
        Route::Missing | Route::Unreachable => false,
    };
    is_spent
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
        self.is_live() && self.state.status.is_some() && is_free
    }

    pub(super) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_owned();
        if !self.is_ready(cx) || text.is_empty() && self.attachments.is_empty() {
            return;
        }
        if text.len() > MAX_TEXT {
            self.act_error = Some("This message is too long for a group.".into());
            return cx.notify();
        }
        self.composer.update(cx, |composer, cx| composer.set_value("", window, cx));
        let event = uuid::Uuid::new_v4().to_string();
        // Agents only see what is new in a thread, so the talk stays in one. While they work in it, a message
        // there would throw their answers away, so it starts another one.
        let thread = self.log.thread().filter(|_| self.status() == Status::Idle).unwrap_or(&event).to_owned();
        let payload = json!({"text": text, "thread_id": thread});
        let (after, files) = (self.log.cursor(), std::mem::take(&mut self.attachments));
        let start = |outbox: &mut Outbox| outbox.start(&self.key.id, &event, payload, after, files.clone());
        self.groups.update(cx, |groups, cx| groups.change_outbox(&self.key.id, start, cx));
        self.send(event, files, window, cx);
    }

    /// Sends the same message once more. If Hermes has it already, nothing happens there.
    pub(super) fn send_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(event) = self.sending(cx).map(|it| it.unsent.event.clone()).filter(|_| self.is_live())
        else {
            return;
        };
        let id = self.key.id.clone();
        let again = |outbox: &mut Outbox| outbox.again(&id);
        if let Some(files) = self.groups.update(cx, |groups, cx| groups.change_outbox(&id, again, cx)) {
            self.send(event, files, window, cx);
        }
    }

    /// Whether a message can go back to the user. If it may have arrived, the log has to say first that it
    /// didn't.
    pub(super) fn can_give_up(&self, cx: &gpui::App) -> bool {
        self.sending(cx).is_some_and(|message| match message.stage {
            Stage::Unsent => true,
            Stage::Unknown => self.gone.is_some() || self.is_live() && message.is_covered(&self.log),
            _ => false,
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

    /// Sends the message that is in the outbox, once Hermes has its files.
    fn send(&mut self, event: String, files: Vec<Attachment>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.act_error = None;
        self.update_items(cx);
        self.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        let seats = self.renew_seats(cx);
        let (groups, room) = (self.groups.clone(), self.params(json!({})));
        let (id, title) = (self.key.id.clone(), self.title.clone());
        cx.spawn_in(window, async move |this, cx| {
            // It is sent even if the user closes the tab meanwhile. The words are on the disk before the wait.
            store::finish().await;
            seats.await;
            let answer = match upload(&gateway, &room, &files, cx).await {
                Ok(uploaded) => {
                    let go = |outbox: &mut Outbox| outbox.go(&id, &event, uploaded);
                    let payload = groups.update(cx, |groups, cx| groups.change_outbox(&id, go, cx));
                    let Some(payload) = payload else { return };
                    // After a crash, the app knows that it may have arrived.
                    store::finish().await;
                    let mut params = room.clone();
                    params["event_id"] = event.as_str().into();
                    params["payload"] = payload;
                    match gateway.call("groups.send", params).await {
                        Ok(answer) => Answer::Arrived(answer["event"]["seq"].as_u64()),
                        Err(error) if is_refused(&error) => Answer::Refused(reason(&error).into()),
                        Err(_) => Answer::Unknown,
                    }
                }
                // Without its files, the message wasn't sent at all.
                Err(error) => Answer::Refused(reason(&error).into()),
            };
            let stage = groups.update(cx, |groups, cx| {
                groups.change_outbox(&id, |outbox| outbox.answer(&id, &event, answer), cx);
                let message = groups.outbox().get(&id).filter(|message| message.unsent.event == event);
                message.map(|message| message.stage)
            });
            let shown = this.update_in(cx, |this, window, cx| {
                // The user still looks at it, so the words go back at once.
                if stage == Some(Stage::Unsent) {
                    let why = this.sending(cx).and_then(|message| message.why.clone()).unwrap_or_default();
                    this.give_up(window, cx);
                    this.act_error = Some(format!("The message wasn't sent. {why}").into());
                }
                this.ask.try_send(()).ok();
                cx.notify();
            });
            if shown.is_err() && stage == Some(Stage::Unsent) {
                groups.update(cx, |groups, cx| groups.say_unsent(&id, &title, cx));
            }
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
                is_due(self.state.route(member), seated_at, renewal, now())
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
        let options = PathPromptOptions { files: true, directories: false, multiple: true, prompt: None };
        let paths = cx.prompt_for_paths(options);
        cx.spawn(async move |this, cx| {
            let paths = paths.await;
            this.update(cx, |this, cx| match paths {
                Ok(Ok(Some(paths))) => this.attach_paths(paths, cx),
                Ok(Err(error)) => {
                    this.act_error = Some(format!("Can't show the file picker: {error:#}").into());
                    cx.notify();
                }
                // The user closed the picker.
                Ok(Ok(None)) | Err(_) => {}
            })
            .ok();
        })
        .detach();
    }

    /// Whether the agents can get files. Those of other machines can't, and then Hermes lets their turns fail.
    pub(super) fn takes_files(&self) -> bool {
        self.room.as_ref().is_some_and(|room| !room.has_peers())
    }

    pub(super) fn attach_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.attach(move || paths.iter().map(|path| Attachment::read(path)).collect(), cx);
    }

    /// Takes images and files from the clipboard. If there are none, the composer pastes the text.
    pub(super) fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let has_text = item.text().is_some_and(|text| !text.trim().is_empty());
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => {
                    self.attach_paths(paths.paths().to_vec(), cx);
                    return true;
                }
                // Programs that copy text often add a picture of it.
                ClipboardEntry::Image(image) if !has_text => {
                    let image = image.clone();
                    let name = format!("Pasted image.{}", image.format.extension());
                    self.attach(move || vec![Attachment::new(name, image.bytes, None)], cx);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn attach(
        &mut self,
        read: impl FnOnce() -> Vec<Result<Attachment>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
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
    }

    #[test]
    fn checks_the_files_of_a_message() {
        assert!(check("a", 5, &[1; 7]).is_ok());
        assert!(check("a", 5, &[1; 8]).is_err());
        assert!(check("a", MAX_FILE + 1, &[]).is_err());
        assert!(check("a", MAX_FILE, &[MAX_FILE]).is_err());
    }
}
