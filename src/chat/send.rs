//! Sends what the user wrote, in a new chat after making that. What Hermes didn't get goes back to where the user writes.

use super::{
    ChatEvent, ChatView, Returned, Upload,
    command::{NotStarted, message_of},
    reply, run, with_references,
};
use crate::{
    agents::find_or_make,
    ago::now,
    attachment::Attachment,
    gateway::{Gateway, Refusal, Subscription},
    history::History,
    ids::{AdmissionId, ChatId, SubmissionId},
    projects::Home,
    quote::Quote,
    refs::Kept,
};
use anyhow::{Result, bail};
use gpui::{Context, Window};
use serde_json::{Value, json};
use std::sync::Arc;

/// Where a message comes from.
pub(super) enum Source {
    Typed,
    /// The user clicked a button.
    App,
    /// Hermes makes the message of this command, right before it goes out.
    Command,
    /// Hermes has made it already, and this is its text. The command is what is shown.
    Made(String),
}

impl ChatView {
    pub(super) fn send(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.send_message(text, Source::Typed, window, cx);
    }

    /// Sends what Hermes made of a command.
    pub(super) fn send_made(
        &mut self,
        command: String,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.send_message(command, Source::Made(text), window, cx);
    }

    /// The history gets the text once Hermes has it, if the user typed it. If a command fails, only what the user typed
    /// comes back, and never what Hermes made of it.
    pub(super) fn send_message(
        &mut self,
        text: String,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(gateway), Some(session)) = (self.gateway.clone(), self.session.clone()) else { return };
        if self.is_closed() {
            // The words go back to where the user writes, which isn't the message box any more.
            if !matches!(source, Source::App) {
                self.give_back(text, Vec::new(), None, window, cx);
            }
            return;
        }
        let attachments = std::mem::take(&mut self.attachments);
        let kept = std::mem::take(&mut self.kept);
        let is_command = matches!(source, Source::Command | Source::Made(_));
        // A command can't be a reply, and what the user replies to waits for the next message.
        let quote = if is_command { None } else { self.quote.take() };
        self.attach_error = None;
        self.rewrite_error = None;
        self.queue_error = None;
        let submission = SubmissionId::new(uuid::Uuid::new_v4().to_string());
        let mut params = self.params(json!({"submission_id": submission}));
        if let Some(quote) = &quote {
            params["reply_to"] = quote.wire();
        }
        let creation = self.key.is_new().then(|| {
            let mut creation =
                json!({"request_id": self.creation, "source": "gui", "profile": self.key.profile});
            if let Some(choice) = &self.model.wanted {
                creation["model"] = choice.model.as_str().into();
                creation["provider"] = choice.provider.as_str().into();
            }
            creation
        });
        let home = self.home.clone();
        let is_permanent = self.is_permanent;
        self.is_preparing = creation.is_some() || !attachments.is_empty() || is_command;
        self.sending += 1;
        self.returned = None;
        self.files.update(cx, |files, _| attachments.iter().for_each(|it| files.add_own(it)));
        let references = kept.iter().map(Kept::shown).chain(attachments.iter().map(Attachment::reference));
        let references = references.collect::<Vec<_>>();
        let shown = with_references(&references, &text);
        self.transcript.set_quote(&submission, quote.clone());
        let changes = match is_command {
            true => self.transcript.send_command(&submission, shown, now()),
            false => self.transcript.send(&submission, shown, now()),
        };
        self.changed(changes, cx);
        self.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        let subscription = self.subscription.clone();
        let profile = (self.key.machine.clone(), self.key.profile.clone());
        cx.spawn_in(window, async move |this, cx| {
            // The message is sent even if the user goes to another chat meanwhile.
            let mut remark = None;
            // Without the chat of an agent, nothing can have been sent.
            let mut has_chat = creation.is_none() || !is_permanent;
            let sending = async {
                let mut unseen = None;
                if let Some(creation) = creation {
                    let (snapshot, was_there) = if is_permanent {
                        let call = async |method: &'static str, params| gateway.call(method, params).await;
                        find_or_make(call, &profile.1, creation).await?
                    } else {
                        (create(&gateway, creation, home).await?, false)
                    };
                    has_chat = true;
                    params["session_id"] = snapshot["session_id"].clone();
                    // It stays here, until the message is sent, if the chat is closed already.
                    unseen = Subscription::new(&gateway, &snapshot, &profile.1);
                    this.update(cx, |this, cx| this.created(&snapshot, was_there, unseen.take(), cx)).ok();
                }
                let words = if let Source::Made(made) = &source { made } else { &text };
                let upload =
                    Upload { gateway: &gateway, session: &session, message: &mut params, is_command };
                upload.run(&kept, &attachments, words, cx).await?;
                if matches!(source, Source::Command) {
                    let (made, note) = message_of(&gateway, &params).await?;
                    params["text"] = made.into();
                    remark = note;
                }
                let result = reply::submit(&gateway, "prompt.submit", params).await;
                drop((unseen, subscription));
                result
            };
            let result = sending.await;
            if result.is_ok() && !matches!(source, Source::App) {
                cx.update(|_, cx| History::add(&gateway, profile, &text, cx)).ok();
            }
            this.update_in(cx, |this, window, cx| {
                this.is_preparing = false;
                this.sending -= 1;
                cx.notify();
                let error = match result {
                    Ok(receipt) => {
                        let id = AdmissionId::new(receipt["admission_id"].as_str().unwrap_or_default());
                        let mut changes = this.transcript.accepted(&submission, &id);
                        if let Some(remark) = remark {
                            changes.extend(this.transcript.add_output(text, remark));
                        }
                        return this.changed(changes, cx);
                    }
                    // Only the answer got lost.
                    Err(_) if this.transcript.is_elsewhere(&submission) => return,
                    Err(error) if error.is::<NotStarted>() => {
                        format!("{} didn't start. {error}", name(&text))
                    }
                    Err(error) => not_sent(&error, has_chat),
                };
                let changes = this.transcript.send_failed(&submission, error);
                this.changed(changes, cx);
                let files = attachments.iter().map(|it| it.key.clone()).collect();
                // Without it, the next try works.
                let quote = quote.filter(|_| gateway.has_replies());
                this.returned = Some(Returned {
                    submission,
                    text: text.clone(),
                    files,
                    kept: kept.clone(),
                    quote: quote.clone(),
                    is_stored: false,
                });
                this.draft_files().splice(0..0, attachments);
                this.give_back(text, kept, quote, window, cx);
                cx.emit(ChatEvent::NotSent);
            })
            .ok();
        })
        .detach();
    }

    /// Puts a message that wasn't sent back to where the user writes.
    pub(super) fn give_back(
        &mut self,
        text: String,
        kept: Vec<Kept>,
        quote: Option<Quote>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.put_aside(&text, &kept, &quote) {
            return;
        }
        // The user may have chosen another message meanwhile.
        self.quote = self.quote.take().or(quote);
        self.kept.splice(0..0, kept);
        self.composer.update(cx, |composer, cx| {
            // The user may have written more meanwhile.
            let both = [text, composer.value().to_string()].join("\n\n");
            composer.set_value(both.trim().to_owned(), window, cx);
        });
    }

    /// Hermes got a message although its receipt was lost, and the chat shows it. So it leaves the box, or Enter would
    /// send it twice. If the user changed anything of it, it stays.
    pub(super) fn drop_returned(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // What is behind an answer or an edit comes back first.
        let is_in_box = !self.answer_box.is_open() && self.editing.is_none();
        let has_arrived = |it: &mut Returned| it.is_stored || self.transcript.has(&it.submission);
        let Some(returned) = self.returned.take_if(|it| is_in_box && has_arrived(it)) else { return };
        if returned.is_same(&self.composer.read(cx).value(), &self.attachments, &self.kept, &self.quote) {
            self.attachments.clear();
            self.kept.clear();
            self.quote = None;
            self.composer.update(cx, |composer, cx| composer.set_value("", window, cx));
        }
    }

    /// Hermes has the chat now, and its events come from here on. If it `was_there`, what is in it has to be read.
    fn created(
        &mut self,
        snapshot: &Value,
        was_there: bool,
        subscription: Option<Subscription>,
        cx: &mut Context<Self>,
    ) {
        self.transcript.is_stale |= was_there;
        self.session_id = ChatId::new(snapshot["session_id"].as_str().unwrap_or_default());
        self.files.update(cx, |files, _| files.set_chat(&self.session_id));
        self.model.open(snapshot);
        self.subscription = subscription.map(Arc::new);
        let seq = snapshot["last_sequence"].as_u64().unwrap_or(0);
        self.heard = snapshot["replay_epoch"].as_str().map(|epoch| (epoch.to_owned(), seq));
        self.key.id = self.session_id.clone();
        self.files.update(cx, |files, _| files.set_owner(self.key.clone()));
        self.origin = run::Origin::Chat;
        cx.emit(ChatEvent::Created);
        cx.notify();
    }
}

/// What the chat says about a message that didn't go out, or may not have.
fn not_sent(error: &anyhow::Error, has_chat: bool) -> String {
    match !has_chat || reply::is_refused(error) {
        true => format!("Your message wasn't sent. {error}"),
        false => format!("Your message may not have been sent. {error}"),
    }
}

/// The command, without its words.
fn name(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or_default()
}

/// Makes a chat, in a project if it has one.
async fn create(gateway: &Gateway, mut params: Value, home: Option<Home>) -> Result<Value> {
    if let Some(home) = &home {
        params["project_id"] = home.id.as_str().into();
        if let Some(folder) = &home.folder {
            params["cwd"] = folder.as_str().into();
            params["cwd_explicit"] = true.into();
        }
    }
    loop {
        let error = match gateway.call("session.create", params.clone()).await {
            Ok(snapshot) => return Ok(snapshot),
            Err(error) => error,
        };
        let (Some(home), Some(refusal)) = (&home, error.downcast_ref::<Refusal>()) else {
            return Err(error);
        };
        if refusal.data["reason"] == "invalid_project" {
            bail!("Hermes doesn't have the project {} any more.", home.name);
        }
        let field = refusal.data["field"].as_str().unwrap_or_default();
        match (field.strip_prefix("params.").unwrap_or(field), &home.folder) {
            ("cwd", Some(folder)) => bail!("The machine doesn't have the folder {folder} of this project."),
            // An older Hermes doesn't know these, and finds the project by the folder.
            (field @ ("project_id" | "cwd_explicit"), Some(_)) if params.get(field).is_some() => {
                params.as_object_mut().map(|params| params.remove(field));
            }
            _ => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    #[test]
    fn without_a_chat_nothing_was_sent() {
        let error = anyhow!("The connection is lost.");
        assert_eq!(not_sent(&error, false), "Your message wasn't sent. The connection is lost.");
        assert_eq!(not_sent(&error, true), "Your message may not have been sent. The connection is lost.");
    }
}
