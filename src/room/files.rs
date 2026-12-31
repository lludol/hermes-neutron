//! The files of a group's messages. Hermes hands them out by the message that they are in, and not by a path.

use super::log::RoomFile;
use crate::{
    attachment::readable_size,
    files::{
        Action, COPIED, Copies, Download, Facts, Fetched, Label, NOT_HERE, Place, Sign, Sound, Sounds,
        Source, Takes, Target, Told, Transfer, busy_buttons, file_buttons, fill_menu, follow, give,
        open_copy, read_for_clipboard, reveal, saved_note, shown_picture, sound, sound_box, sound_buttons,
    },
    gateway::Gateway,
    groups::rooms::RoomKey,
    picture::Picture,
    refs,
    theme::{Theme, loader, video_icon},
};
use anyhow::{Context as _, Result, anyhow};
use base64::{Engine, prelude::BASE64_STANDARD};
use futures::{channel::oneshot, executor::block_on};
use gpui::{AnyElement, ClipboardItem, Context, Render, SharedString, Window, div, prelude::*};
use gpui_kit::component::{
    Sizable,
    button::Button,
    menu::{ContextMenuExt, PopupMenu},
};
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
    is_copied: bool,
    /// See [`Label::menus`].
    menus: usize,
}

/// It is only a store that the room draws from.
pub struct RoomFiles {
    room: RoomKey,
    gateway: Option<Arc<Gateway>>,
    files: HashMap<String, Known>,
    /// The sound of a file of this group that is played, or fetched to be played.
    sound: Option<Sound>,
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
        Self { room, gateway: None, files: HashMap::new(), sound: None }
    }

    pub fn set_gateway(&mut self, gateway: Option<Arc<Gateway>>) {
        self.gateway = gateway;
        // What failed may work now. What is still on its way hears itself that its connection is gone.
        // A picture that is shown stays.
        self.files.retain(|_, file| file.error.take().is_none() || file.picture.is_some());
    }

    fn fetch(&mut self, file: &RoomFile, target: Target, cx: &mut Context<Self>) {
        let gateway = self.gateway.clone();
        // What is on this computer needs no connection.
        if gateway.is_none() && target == Target::Message {
            return;
        }
        let known = self.files.entry(file.id.clone()).or_default();
        if known.is_busy {
            return;
        }
        (known.is_busy, known.was_asked, known.error, known.is_copied) = (true, true, None, false);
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
            let answer = gateway.context(NOT_HERE)?.transfer("groups.attachment.download", params).await;
            content(&answer.map_err(|error| anyhow!(crate::groups::reason(&error)))?)
        };
        let source = self.source(file);
        if target == Target::Message {
            let show = async move {
                let picture = asking.await.and_then(|bytes| Picture::decode(&bytes));
                sender.send(picture.map(Fetched::Picture)).ok();
            };
            cx.background_spawn(show).detach();
        } else {
            let (source, copies, running) = (source.clone(), Copies::of(cx), transfer.clone());
            let room = self.room.id.clone();
            let takes = Takes::of(cx);
            // It can wait long, and must not keep the threads of the app from others.
            thread::spawn(move || {
                // A file that is here already isn't asked for.
                let load = |part: &Path| {
                    let bytes = block_on(asking)?;
                    running.copy(Some(bytes.len() as u64), &mut &bytes[..], &mut running.open(part)?)
                };
                let file = match target {
                    Target::Downloads => copies.save(&source, &running, load).map(Fetched::File),
                    Target::Clipboard => {
                        let read = |path: &Path| read_for_clipboard(path, takes);
                        copies.use_file(&source, &room, &running, load, read).map(Fetched::Item)
                    }
                    Target::Sound => copies.use_file(&source, &room, &running, load, sound::read),
                    Target::Program | Target::Folder | Target::Message => {
                        copies.open(&source, &room, &running, load).map(Fetched::File)
                    }
                };
                sender.send(file).ok();
            });
        }
        cx.spawn(async move |this, cx| {
            let result = result.await.unwrap_or_else(|_| Err(anyhow!("The download failed. Try it again.")));
            if target != Target::Message {
                // Also for the others that show this file.
                cx.update(Copies::changed);
            }
            if let (Target::Downloads, Ok(Fetched::File(path))) = (target, &result) {
                cx.update(|cx| follow(&source, path, cx));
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
                    Ok(Fetched::File(path)) if target == Target::Folder => cx.reveal_path(&path),
                    Ok(Fetched::Item(item)) => this.give(id, item, cx),
                    Ok(Fetched::Sound(file, length)) => sound::play(this, &id, file, length, cx),
                    // The record has its place.
                    Ok(Fetched::File(_)) => {}
                    Err(error) => {
                        known.error = Some(format!("{error:#}").into());
                        if target == Target::Sound {
                            this.sound.take_if(|sound| sound.is_of(&id));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn give(&mut self, id: String, item: ClipboardItem, cx: &mut Context<Self>) {
        give(item, cx, move |this, told, cx| {
            let Some(known) = this.files.get_mut(&id) else { return };
            known.is_copied = matches!(told, Told::Copied);
            // The user may be doing something else with it since.
            if let (Told::Failed(why), false) = (told, known.is_busy) {
                known.error = Some(why);
            }
            cx.notify();
        });
    }

    /// What the menu that opens now depends on.
    fn facts(&mut self, file: &RoomFile, cx: &mut Context<Self>) -> Option<Facts> {
        self.files.get_mut(&file.id)?.menus += 1;
        cx.notify();
        let known = self.files.get(&file.id)?;
        let (copies, id) = (Copies::of(cx), self.source(file).id());
        Some(Facts {
            place: Place::Theirs { is_here: copies.is_here(&id), is_saved: copies.saved(&id).is_some() },
            can_open: refs::can_open(&file.name),
            is_picture: file.is_image,
            is_busy: known.is_busy,
            can_fetch: self.gateway.is_some(),
            takes: Takes::of(cx),
        })
    }

    /// Does what the user chose in the menu of a file.
    fn act(&mut self, file: &RoomFile, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Open => self.open(file, cx),
            Action::Copy => self.fetch(file, Target::Clipboard, cx),
            Action::Save => self.fetch(file, Target::Downloads, cx),
            Action::Show => self.fetch(file, Target::Folder, cx),
        }
    }

    fn source(&self, file: &RoomFile) -> Source {
        Source::in_group(&self.room.id, &file.id, &file.name)
    }

    fn open(&mut self, file: &RoomFile, cx: &mut Context<Self>) {
        let wanted = file.clone();
        // A group without a tab has no view.
        let fetch = move |this: &mut Self, cx: &mut Context<Self>| this.fetch(&wanted, Target::Program, cx);
        open_copy(self.source(file), |_| true, cx, fetch);
    }

    /// Only for a click.
    fn play(&mut self, file: &RoomFile, cx: &mut Context<Self>) {
        sound::begin(self, &file.id, cx);
        self.fetch(file, Target::Sound, cx);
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
        // An open menu is kept by this name, so it has the group too.
        let id = SharedString::from(format!("{}-{}-{}", self.room.id.text(), file.event, file.id));
        let menu = {
            let (this, file) = (cx.weak_entity(), file.clone());
            move |menu: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
                let facts = this.update(cx, |this, cx| this.facts(&file, cx));
                let Ok(Some(facts)) = facts else { return menu };
                let (this, file) = (this.clone(), file.clone());
                fill_menu(menu, facts, move |action, _, cx| {
                    this.update(cx, |this, cx| this.act(&file, action, cx)).ok();
                })
            }
        };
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
        let label = Label { name: file.name.clone(), is_image: file.is_image, menus: known.menus };
        if let Some(picture) = &known.picture {
            let note = match &known.error {
                _ if known.is_busy => is_slow.then(|| (size(), theme.muted)),
                error => error.clone().map(|error| (error, theme.error)),
            };
            let download = known.download.as_ref();
            let (open, cancel) = (open_file(), cancel_file());
            let sign = Sign::of(known.is_busy, known.is_copied);
            return shown_picture(id, picture, label, note, download, sign, open, cancel, menu, theme);
        }
        let button = |name: &str, label: &'static str| {
            Button::new(SharedString::from(format!("{name}-{id}"))).xsmall().outline().label(label)
        };
        let playing = self.sound.as_ref().filter(|it| it.is_of(&file.id));
        let play = sound::is_offered(&file.name).then(|| match playing {
            Some(_) => button("stop", "Stop").on_click(cx.listener(|this, _, _, cx| this.stop_sound(cx))),
            None => {
                let file = file.clone();
                button("play", "Play").on_click(cx.listener(move |this, _, _, cx| this.play(&file, cx)))
            }
        });
        let buttons = if known.is_busy {
            // While a sound is fetched to be played, Stop ends that.
            let buttons = match known.download.as_ref().is_some_and(Download::is_for_sound) {
                true => file_buttons().child(loader(12., theme.accent)),
                false => busy_buttons(&id, known.download.as_ref(), cancel_file(), theme),
            };
            match playing {
                Some(_) => sound_buttons(play, buttons),
                None => buttons,
            }
        } else {
            let open = refs::can_open(&file.name).then(|| {
                let open = button("open", "Open").on_click(open_file());
                match refs::is_video(&file.name) {
                    true => open.icon(video_icon()),
                    false => open,
                }
            });
            file_buttons().children(play).children(open).child(
                match known.id.clone().filter(|_| saved.is_some()) {
                    Some(id) => {
                        button("reveal", "Show in folder").on_click(move |_, _, cx| reveal(id.clone(), cx))
                    }
                    None => button("save", "Save").on_click(act(Target::Downloads)),
                },
            )
        };
        let note = match (&known.error, saved) {
            _ if known.is_busy => is_slow.then(|| (size(), theme.muted)),
            (Some(error), _) => Some((error.clone(), theme.error)),
            (None, _) if known.is_copied => Some((COPIED.into(), theme.success)),
            (None, Some(path)) => Some((saved_note(&path), theme.success)),
            (None, None) => None,
        };
        let is_error = !known.is_busy && known.error.is_some();
        let line = playing.and_then(|sound| sound.line(theme));
        let row = sound_box(id, label, line, note, is_error, buttons, theme);
        row.context_menu(menu).into_any_element()
    }
}

impl Sounds for RoomFiles {
    fn sound(&mut self) -> &mut Option<Sound> {
        &mut self.sound
    }

    fn end_fetch(&mut self, id: &str, cx: &mut Context<Self>) {
        let download = self.files.get(id).and_then(|it| it.download.as_ref());
        if download.is_some_and(Download::is_for_sound) {
            self.cancel(id, cx);
        }
    }

    fn cannot_play(&mut self, id: &str, why: SharedString) {
        if let Some(known) = self.files.get_mut(id) {
            known.error = Some(why);
        }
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
