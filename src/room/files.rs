//! The files of a group's messages. Hermes hands them out by the message that they are in, and not by a path.

use super::log::RoomFile;
use crate::{
    attachment::readable_size,
    files::{
        Copies, Download, Fetched, Source, Target, Transfer, busy_buttons, file_box, file_buttons, open_copy,
        reveal, saved_note, shown_picture,
    },
    gateway::Gateway,
    groups::rooms::RoomKey,
    picture::Picture,
    refs,
    theme::Theme,
};
use anyhow::{Context as _, Result, anyhow};
use base64::{Engine, prelude::BASE64_STANDARD};
use futures::{channel::oneshot, executor::block_on};
use gpui::{AnyElement, Context, Render, SharedString, Window, div, prelude::*};
use gpui_kit::component::{Sizable, button::Button};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, sync::Arc, thread};

/// Larger images are only shown when the user opens them.
const MAX_IMAGE: usize = 25 * 1024 * 1024;

#[derive(Default)]
struct Known {
    picture: Option<Picture>,
    /// Its name in [`Copies`], once these know that the group shows it.
    id: Option<String>,
    is_busy: bool,
    /// What the user waits for, and can cancel.
    download: Option<Download>,
    was_asked: bool,
    error: Option<SharedString>,
}

/// It is only a store that the room draws from.
pub struct RoomFiles {
    room: RoomKey,
    gateway: Option<Arc<Gateway>>,
    files: HashMap<String, Known>,
}

impl Render for RoomFiles {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl RoomFiles {
    pub fn new(room: RoomKey, cx: &mut Context<Self>) -> Self {
        Copies::observe(cx, |_, cx| cx.notify());
        // The window keeps the pixels of images until it is told otherwise.
        cx.on_release(|this, cx| {
            this.files.values().filter_map(|file| file.download.as_ref()).for_each(Download::leave);
            for picture in this.files.drain().filter_map(|(_, file)| file.picture) {
                cx.drop_image(picture.image, None);
            }
        })
        .detach();
        Self { room, gateway: None, files: HashMap::new() }
    }

    pub fn set_gateway(&mut self, gateway: Option<Arc<Gateway>>) {
        self.gateway = gateway;
        // What failed may work now. What is still on its way hears itself that its connection is gone.
        // A picture that is shown stays.
        self.files.retain(|_, file| file.error.take().is_none() || file.picture.is_some());
    }

    fn fetch(&mut self, file: &RoomFile, target: Target, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        let known = self.files.entry(file.id.clone()).or_default();
        if known.is_busy {
            return;
        }
        (known.is_busy, known.was_asked, known.error) = (true, true, None);
        let params = json!({
            "profile": self.room.profile, "room_id": self.room.id, "event_id": file.event,
            "attachment_id": file.id,
        });
        let id = file.id.clone();
        let transfer = Transfer::new();
        if target != Target::Message {
            known.download = Some(Download::new(transfer.clone(), target));
            let id = id.clone();
            Download::watch(transfer.clone(), cx, move |this: &mut Self| {
                this.files.get_mut(&id)?.download.as_mut()
            });
        }
        let (sender, result) = oneshot::channel();
        let asking = async move {
            let answer = gateway.transfer("groups.attachment.download", params).await;
            content(&answer.map_err(|error| anyhow!(crate::groups::reason(&error)))?)
        };
        if target == Target::Message {
            let show = async move {
                let picture = asking.await.and_then(|bytes| Picture::decode(&bytes));
                sender.send(picture.map(Fetched::Picture)).ok();
            };
            cx.background_spawn(show).detach();
        } else {
            let (source, copies, running) = (self.source(file), Copies::of(cx), transfer.clone());
            // It can wait long, and must not keep the threads of the app from others.
            thread::spawn(move || {
                // A file that is here already isn't asked for.
                let load = |part: &Path| {
                    let bytes = block_on(asking)?;
                    running.copy(Some(bytes.len() as u64), &mut &bytes[..], &mut running.open(part)?)
                };
                let file = match target {
                    Target::Downloads => copies.save(&source, &running, load),
                    _ => copies.open(&source, &running, load),
                };
                sender.send(file.map(Fetched::File)).ok();
            });
        }
        cx.spawn(async move |this, cx| {
            let result = result.await.unwrap_or_else(|_| Err(anyhow!("The download failed. Try it again.")));
            if target != Target::Message {
                // Also for the others that show this file.
                cx.update(Copies::changed);
            }
            this.update(cx, |this, cx| {
                let Some(known) = this.files.get_mut(&id) else { return };
                // The user may have started another one since.
                if transfer.is_cancelled() {
                    return;
                }
                (known.is_busy, known.download) = (false, None);
                match result {
                    Ok(Fetched::Picture(picture)) => known.picture = Some(picture),
                    Ok(Fetched::File(path)) if target == Target::Program => cx.open_with_system(&path),
                    // The record has its place.
                    Ok(Fetched::File(_)) => {}
                    Err(error) => known.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn source(&self, file: &RoomFile) -> Source {
        Source::in_group(&self.room.id, &file.id, &file.name)
    }

    fn open(&mut self, file: &RoomFile, cx: &mut Context<Self>) {
        let wanted = file.clone();
        open_copy(self.source(file), cx, move |this, cx| this.fetch(&wanted, Target::Program, cx));
    }

    fn cancel(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(known) = self.files.get_mut(id) else { return };
        let Some(download) = known.download.take() else { return };
        download.cancel(cx);
        known.is_busy = false;
        cx.notify();
    }

    pub fn element(&mut self, file: &RoomFile, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let is_wanted = file.is_image && file.size <= MAX_IMAGE && self.gateway.is_some();
        if is_wanted && !self.files.get(&file.id).is_some_and(|known| known.was_asked) {
            self.fetch(file, Target::Message, cx);
        }
        let source = self.source(file);
        let known = self.files.entry(file.id.clone()).or_default();
        if known.id.is_none() {
            known.id = Some(source.id());
            Copies::of(cx).show(&source, &self.room.id.text(), cx);
        }
        let saved = known.id.as_ref().and_then(|id| Copies::of(cx).saved(id));
        let id = SharedString::from(format!("{}-{}", file.event, file.id));
        let act = |target| {
            let file = file.clone();
            cx.listener(move |this, _, _, cx| this.fetch(&file, target, cx))
        };
        let open_file = || {
            let file = file.clone();
            cx.listener(move |this, _, _, cx| this.open(&file, cx))
        };
        let cancel_file = || {
            let file = file.id.clone();
            cx.listener(move |this, _, _, cx| this.cancel(&file, cx))
        };
        // Hermes sends it in one piece, so nobody knows how much of it is there.
        let size = || format!("Loading {}", readable_size(file.size)).into();
        let is_slow = known.download.as_ref().is_some_and(Download::is_slow);
        if let Some(picture) = &known.picture {
            let note = match &known.error {
                _ if known.is_busy => is_slow.then(|| (size(), theme.muted)),
                error => error.clone().map(|error| (error, theme.error)),
            };
            let (name, download) = (file.name.clone(), known.download.as_ref());
            let (open, cancel) = (open_file(), cancel_file());
            return shown_picture(id, picture, name, note, download, known.is_busy, open, cancel, theme);
        }
        let button = |name: &str, label: &'static str| {
            Button::new(SharedString::from(format!("{name}-{id}"))).xsmall().outline().label(label)
        };
        let buttons = if known.is_busy {
            busy_buttons(&id, known.download.as_ref(), cancel_file(), theme)
        } else {
            let open = refs::can_open(&file.name).then(|| button("open", "Open").on_click(open_file()));
            file_buttons().children(open).child(match known.id.clone().filter(|_| saved.is_some()) {
                Some(id) => {
                    button("reveal", "Show in folder").on_click(move |_, _, cx| reveal(id.clone(), cx))
                }
                None => button("save", "Save").on_click(act(Target::Downloads)),
            })
        };
        let note = match (&known.error, saved) {
            _ if known.is_busy => is_slow.then(|| (size(), theme.muted)),
            (Some(error), _) => Some((error.clone(), theme.error)),
            (None, Some(path)) => Some((saved_note(&path), theme.success)),
            (None, None) => None,
        };
        let is_error = !known.is_busy && known.error.is_some();
        file_box(id, file.is_image, file.name.clone(), note, is_error, buttons, theme).into_any_element()
    }
}

/// The file in an answer. Without one, there must be no empty file.
fn content(answer: &Value) -> Result<Vec<u8>> {
    let data = answer["data_base64"].as_str().context("Hermes sent no file.")?;
    BASE64_STANDARD.decode(data).context("Hermes sent a file that can't be read.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_without_a_whole_file_is_an_error() {
        assert_eq!(content(&json!({"data_base64": "dGV4dA=="})).unwrap(), b"text");
        for broken in [json!({}), json!({"data_base64": null}), json!({"data_base64": "dGV4d"})] {
            assert!(content(&broken).is_err());
        }
    }
}
