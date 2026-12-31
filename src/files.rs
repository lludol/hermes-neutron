//! The files in a chat's messages: images are shown, and other files can be opened or saved.

mod clean;
mod clip;
mod copies;
mod gather;
#[cfg(test)]
mod kit;
mod length;
mod menu;
mod place;
pub mod sound;
mod transfer;

pub use clean::{Clearing, Overview};
pub use clip::{Takes, Told, follow, give, read as read_for_clipboard};
pub use copies::{Copies, Source, folder_name, save_new, saved_folder, saved_note};
pub use menu::{Action, Facts, Place, fill as fill_menu};
pub use sound::{Sound, Sounds, buttons as sound_buttons, sound_box};
pub use transfer::{Transfer, end_all};

use crate::{
    api::{self, Session},
    attachment::Attachment,
    chat::ChatKey,
    ids::ChatId,
    picture::Picture,
    refs,
    theme::{Theme, file_name, image_icon, loader, title_tooltip, video_icon},
};
use anyhow::{Context as _, Result, anyhow, bail};
use futures::channel::oneshot;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Hsla, Rems, Render, SharedString, Stateful,
    Window, div, img, prelude::*, rems,
};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::{ContextMenuExt, PopupMenu},
};
use std::{
    collections::HashMap,
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use transfer::Meter;

/// The largest image that is fetched only to be shown.
const MAX_IMAGE: u64 = 25 * 1024 * 1024;

/// How often the progress of a download is read.
const TICK: Duration = Duration::from_millis(250);

/// Enough for the name and one more line, so that nothing moves when a download starts or ends.
const ROW_HEIGHT: Rems = rems(3.5);

/// Why a file can't be used without a connection.
pub const NOT_HERE: &str = "The file isn't on this computer, and there is no connection to Hermes.";

pub struct Files {
    session: Option<Session>,
    /// The chat in the list. It has no id before its first message.
    owner: ChatKey,
    /// The gateway's name for the chat, which decides what files it hands out.
    chat: ChatId,
    files: HashMap<String, RemoteFile>,
    /// The chat has no tab now, and is only kept.
    is_closed: bool,
    /// The sound of a file of this chat that is played, or fetched to be played.
    sound: Option<Sound>,
}

/// What the app has of a file that a message names.
#[derive(Default)]
struct RemoteFile {
    picture: Option<Picture>,
    /// Only for a file that the user attached here.
    own: Option<Own>,
    /// Its name in [`Copies`], once these know that the chat shows it.
    id: Option<String>,
    state: State,
    download: Option<Download>,
    is_copied: bool,
    /// See [`Label::menus`].
    menus: usize,
}

/// A file of the user.
#[derive(Clone)]
struct Own {
    /// Where he has it, unless it was pasted.
    path: Option<PathBuf>,
    /// What was pasted, since it is nowhere else.
    pasted: Option<Arc<Vec<u8>>>,
}

impl Own {
    /// What its menu does. It is never recorded, moved or deleted.
    fn run(&self, target: Target, takes: Takes) -> Result<Fetched> {
        let path = self.path.as_ref().filter(|path| path.exists());
        match (path, &self.pasted) {
            (Some(path), _) if target == Target::Clipboard => clip::read(path, takes).map(Fetched::Item),
            (Some(path), _) => Ok(Fetched::File(path.clone())),
            (None, Some(bytes)) if target == Target::Clipboard => clip::pasted(bytes).map(Fetched::Item),
            (None, _) => bail!("The file isn't where it was any more."),
        }
    }
}

/// A download that the user has asked for, and so waits for.
pub struct Download {
    transfer: Transfer,
    target: Target,
    started: Instant,
    meter: Meter,
    /// Whether it takes long enough to show its progress, and a way to end it.
    is_slow: bool,
    progress: Option<SharedString>,
}

impl Download {
    pub fn new(transfer: Transfer, target: Target) -> Self {
        let (started, meter) = (Instant::now(), Meter::default());
        Self { transfer, target, started, meter, is_slow: false, progress: None }
    }

    pub fn is_slow(&self) -> bool {
        self.is_slow
    }

    /// Whether the file is fetched to be played.
    pub fn is_for_sound(&self) -> bool {
        self.target == Target::Sound
    }

    /// Reads how far it is, and says whether there is something new to show.
    fn read(&mut self) -> bool {
        let time = self.started.elapsed().as_secs_f64();
        let progress = self.meter.read(&self.transfer, time).map(SharedString::from);
        let is_slow = Meter::is_slow(time);
        let is_new = (self.is_slow, &self.progress) != (is_slow, &progress);
        (self.is_slow, self.progress) = (is_slow, progress);
        is_new
    }

    /// Reads the progress until the view that shows it has it no more.
    pub fn watch<V: 'static>(
        transfer: Transfer,
        cx: &mut Context<V>,
        find: impl Fn(&mut V) -> Option<&mut Self> + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let is_running = this.update(cx, |this, cx| {
                    let Some(download) = find(this).filter(|it| it.transfer == transfer) else {
                        return false;
                    };
                    if download.read() {
                        cx.notify();
                    }
                    true
                });
                if !is_running.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Ends it, and removes what is there of the file.
    pub fn cancel(self, cx: &App) {
        self.transfer.cancel();
        cx.background_spawn(async move { self.transfer.clean_up() }).detach();
    }

    /// Nothing opens after its tab is closed. What the user saves still gets its file.
    pub fn leave(&self) {
        if self.target.is_for_desktop() {
            self.transfer.cancel();
        }
    }
}

#[derive(Default, PartialEq)]
enum State {
    #[default]
    New,
    Busy,
    Done,
    Failed(SharedString),
}

/// Where a file goes.
#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    /// It is only shown.
    Message,
    /// A private copy, which another program opens.
    Program,
    Downloads,
    /// The same as for a program, but then its folder is shown.
    Folder,
    Clipboard,
    /// The same as for a program, but the app plays it.
    Sound,
}

impl Target {
    /// It does something on the desktop once the file is there, which only a chat or group with a tab may do.
    fn is_for_desktop(self) -> bool {
        matches!(self, Self::Program | Self::Folder | Self::Clipboard | Self::Sound)
    }
}

/// What came of a download.
pub enum Fetched {
    Picture(Picture),
    File(PathBuf),
    Item(ClipboardItem),
    /// With its length, if the file says it.
    Sound(File, Option<Duration>),
}

impl Files {
    pub fn new(owner: ChatKey, cx: &mut Context<Self>) -> Self {
        Copies::observe(cx, |_, cx| cx.notify());
        cx.on_release(|this, cx| {
            this.files.values().filter_map(|file| file.download.as_ref()).for_each(Download::leave);
            // The window keeps the pixels of images until it is told otherwise.
            this.drop_pictures(cx);
        })
        .detach();
        let (chat, files) = (owner.id.clone(), HashMap::new());
        Self { session: None, chat, owner, files, is_closed: false, sound: None }
    }

    pub fn connected(&mut self, session: Session, cx: &mut Context<Self>) {
        self.session = Some(session);
        // What failed may work now. A picture that is shown stays.
        self.files.retain(|_, file| {
            let has_failed = matches!(file.state, State::Failed(_));
            if has_failed {
                file.state = State::Done;
            }
            !has_failed || file.picture.is_some()
        });
        cx.notify();
    }

    pub fn set_chat(&mut self, chat: &ChatId) {
        self.chat = chat.clone();
    }

    /// Whether the chat has lost its tab. What the user waited for there still comes, but nothing opens then.
    pub fn set_closed(&mut self, is_closed: bool, cx: &mut Context<Self>) {
        self.is_closed = is_closed;
        if is_closed {
            self.stop_sound(cx);
        }
    }

    /// Hermes has the chat now, and this is its name in the list.
    pub fn set_owner(&mut self, owner: ChatKey) {
        self.owner = owner;
    }

    fn source(&self, path: &str) -> Source {
        Source::in_chat(&self.owner.machine, &self.owner.profile, path)
    }

    /// Shows a file of the user, which needs no download.
    pub fn add_own(&mut self, attachment: &Attachment) {
        let file = RemoteFile {
            picture: attachment.picture.clone(),
            own: Some(Own {
                path: attachment.path.clone(),
                pasted: attachment.path.is_none().then(|| attachment.bytes.clone()),
            }),
            state: State::Done,
            ..Default::default()
        };
        self.files.insert(attachment.key.clone(), file);
    }

    fn drop_pictures(&mut self, cx: &mut App) {
        for picture in self.files.drain().filter_map(|(_, file)| file.picture) {
            cx.drop_image(picture.image, None);
        }
    }

    fn fetch(&mut self, path: &str, target: Target, cx: &mut Context<Self>) {
        let session = self.session.clone();
        // What is on this computer needs no connection.
        if session.is_none() && target == Target::Message {
            return;
        }
        let source = self.source(path);
        let file = self.files.entry(path.to_owned()).or_default();
        if file.state == State::Busy {
            return;
        }
        (file.state, file.is_copied) = (State::Busy, false);
        let request = Request {
            session,
            source: source.clone(),
            own: file.own.clone().filter(|own| match target {
                Target::Folder | Target::Clipboard => true,
                // Without it, Hermes may still have the file.
                Target::Sound => own.path.as_ref().is_some_and(|path| path.exists()),
                Target::Message | Target::Program | Target::Downloads => false,
            }),
            takes: Takes::of(cx),
            owner: self.owner.clone(),
            chat: self.chat.clone(),
            path: path.to_owned(),
            target,
            transfer: Transfer::new(),
        };
        let path = path.to_owned();
        let transfer = request.transfer.clone();
        if target != Target::Message {
            file.download = Some(Download::new(transfer.clone(), target));
            let path = path.clone();
            Download::watch(transfer.clone(), cx, move |this: &mut Self| {
                this.files.get_mut(&path)?.download.as_mut()
            });
        }
        let copies = Copies::of(cx);
        let (sender, result) = oneshot::channel();
        let run = move || _ = sender.send(request.run(&copies));
        match target {
            Target::Message => cx.background_spawn(async move { run() }).detach(),
            // It can take long, and must not keep the threads of the app from others.
            Target::Program | Target::Downloads | Target::Folder | Target::Clipboard | Target::Sound => {
                _ = thread::spawn(run);
            }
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
                let Some(file) = this.files.get_mut(&path) else { return };
                // The user may have started another one since.
                if transfer.is_cancelled() {
                    return;
                }
                file.download = None;
                file.state = State::Done;
                match result {
                    Ok(_) if this.is_closed && target.is_for_desktop() => {}
                    Ok(Fetched::Picture(picture)) => file.picture = Some(picture),
                    Ok(Fetched::File(path)) if target == Target::Program => cx.open_with_system(&path),
                    Ok(Fetched::File(path)) if target == Target::Folder => cx.reveal_path(&path),
                    Ok(Fetched::Item(item)) => this.give(path, item, cx),
                    Ok(Fetched::Sound(file, length)) => sound::play(this, &path, file, length, cx),
                    // The record has its place.
                    Ok(Fetched::File(_)) => {}
                    Err(error) => {
                        file.state = State::Failed(format!("{error:#}").into());
                        if target == Target::Sound {
                            this.sound.take_if(|sound| sound.is_of(&path));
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

    fn give(&mut self, path: String, item: ClipboardItem, cx: &mut Context<Self>) {
        give(item, cx, move |this, told, cx| {
            let Some(file) = this.files.get_mut(&path) else { return };
            file.is_copied = matches!(told, Told::Copied);
            // The user may be doing something else with it since.
            if let (Told::Failed(why), State::Done) = (told, &file.state) {
                file.state = State::Failed(why);
            }
            cx.notify();
        });
    }

    /// What the menu that opens now depends on.
    fn facts(&mut self, path: &str, is_remote: bool, cx: &mut Context<Self>) -> Option<Facts> {
        self.files.get_mut(path)?.menus += 1;
        cx.notify();
        let file = self.files.get(path)?;
        let copies = Copies::of(cx);
        let id = self.source(path).id();
        let place = match &file.own {
            Some(own) => Place::Own { has_folder: own.path.is_some() },
            None if is_remote && file.picture.is_none() => Place::Web,
            None => Place::Theirs { is_here: copies.is_here(&id), is_saved: copies.saved(&id).is_some() },
        };
        // A picture that was pasted is in no file.
        let has_file = file.own.as_ref().is_none_or(|own| own.path.is_some());
        Some(Facts {
            place,
            can_open: is_remote || has_file && refs::can_open(path),
            is_picture: is_remote || refs::is_image(path),
            is_busy: file.state == State::Busy,
            can_fetch: is_remote || self.session.is_some(),
            takes: Takes::of(cx),
        })
    }

    /// Does what the user chose in the menu of a file.
    fn act(&mut self, path: &str, is_remote: bool, action: Action, cx: &mut Context<Self>) {
        if action == Action::Open {
            return if is_remote { cx.open_url(path) } else { self.open(path, cx) };
        }
        if is_remote {
            // Its address is written down only now that the user keeps it.
            self.note(path, cx);
        }
        let target = match action {
            Action::Open => return,
            Action::Copy => Target::Clipboard,
            Action::Save => Target::Downloads,
            Action::Show => Target::Folder,
        };
        self.fetch(path, target, cx);
    }

    fn cancel(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(file) = self.files.get_mut(path) else { return };
        let Some(download) = file.download.take() else { return };
        download.cancel(cx);
        file.state = State::Done;
        cx.notify();
    }

    /// Only for a click.
    fn play(&mut self, path: &str, cx: &mut Context<Self>) {
        sound::begin(self, path, cx);
        self.fetch(path, Target::Sound, cx);
    }

    fn open(&mut self, path: &str, cx: &mut Context<Self>) {
        // The user's own file may have moved since.
        let own = self.files.get(path).and_then(|file| file.own.as_ref()?.path.clone());
        if let Some(own) = own.filter(|own| own.exists()) {
            return cx.open_with_system(&own);
        }
        let (source, path) = (self.source(path), path.to_owned());
        let fetch = move |this: &mut Self, cx: &mut Context<Self>| this.fetch(&path, Target::Program, cx);
        open_copy(source, |this| !this.is_closed, cx, fetch);
    }

    /// Tells the record once that this chat shows a file of Hermes.
    fn note(&mut self, path: &str, cx: &mut Context<Self>) {
        let source = self.source(path);
        let Some(file) = self.files.get_mut(path) else { return };
        if file.own.is_none() && file.id.is_none() && !self.owner.is_new() {
            file.id = Some(source.id());
            Copies::of(cx).show(&source, &self.owner.id.text(), cx);
        }
    }

    /// Draws a file. An image on the web is only fetched when the user asks, since its address could tell
    /// others what is in the chat.
    pub fn element(
        &mut self,
        id: (u64, usize),
        path: &str,
        is_remote: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file = self.files.entry(path.to_owned()).or_default();
        let is_image = is_remote || refs::is_image(path);
        if is_image && !is_remote && file.state == State::New && self.session.is_some() {
            self.fetch(path, Target::Message, cx);
        }
        if !is_remote {
            self.note(path, cx);
        }
        let Some(file) = self.files.get(path) else { return div().into_any_element() };
        // An open menu is kept by this name, so it has the chat too.
        let ChatKey { machine, profile, id: chat } = &self.owner;
        let id = SharedString::from(format!("{machine}-{profile}-{}-{}-{}-{path}", chat.text(), id.0, id.1));
        let menu = {
            let (this, path) = (cx.weak_entity(), path.to_owned());
            move |menu: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
                let facts = this.update(cx, |this, cx| this.facts(&path, is_remote, cx));
                let Ok(Some(facts)) = facts else { return menu };
                let (this, path) = (this.clone(), path.clone());
                fill_menu(menu, facts, move |action, _, cx| {
                    this.update(cx, |this, cx| this.act(&path, is_remote, action, cx)).ok();
                })
            }
        };
        let on_click = |path: &str, act: fn(&mut Self, &str, &mut Context<Self>)| {
            let path = path.to_owned();
            cx.listener(move |this, _, _, cx| act(this, &path, cx))
        };
        if let Some(picture) = &file.picture {
            let open = on_click(path, if is_remote { |_, path, cx| cx.open_url(path) } else { Self::open });
            let cancel = on_click(path, Self::cancel);
            let note = match &file.state {
                State::Busy => {
                    file.download.as_ref().and_then(|it| it.progress.clone()).map(|it| (it, theme.muted))
                }
                State::Failed(error) => Some((error.clone(), theme.error)),
                _ => None,
            };
            let label = Label { name: refs::name(path).to_owned().into(), is_image, menus: file.menus };
            let sign = Sign::of(file.state == State::Busy, file.is_copied);
            let download = file.download.as_ref();
            return shown_picture(id, picture, label, note, download, sign, open, cancel, menu, theme);
        }
        let is_busy = file.state == State::Busy;
        // While a sound is fetched to be played, Stop ends that.
        let fetches_sound = file.download.as_ref().is_some_and(Download::is_for_sound);
        let sound = self.sound.as_ref().filter(|sound| sound.is_of(path));
        // What the user pasted is in no file.
        let has_file = file.own.as_ref().is_none_or(|own| own.path.is_some());
        let saved = file.id.as_ref().and_then(|id| Copies::of(cx).saved(id));
        let name = match is_remote {
            true => format!("Image on {}", path.split('/').nth(2).unwrap_or_default()),
            false => refs::name(path).to_owned(),
        };
        let button = |name: &str, label: &str| {
            Button::new(SharedString::from(format!("{name}-{id}"))).xsmall().outline().label(label.to_owned())
        };
        let play = (has_file && !is_remote && sound::is_offered(path)).then(|| match sound {
            Some(_) => button("stop", "Stop").on_click(cx.listener(|this, _, _, cx| this.stop_sound(cx))),
            None => button("play", "Play").on_click(on_click(path, Self::play)),
        });
        let mut buttons = file_buttons();
        if is_busy {
            let cancel = on_click(path, Self::cancel);
            buttons = match fetches_sound {
                true => file_buttons().child(loader(12., theme.accent)),
                false => busy_buttons(&id, file.download.as_ref(), cancel, theme),
            };
            // Stop stays first also while another button waits for the file.
            if sound.is_some() {
                buttons = sound_buttons(play, buttons);
            }
        } else if is_remote {
            let show = on_click(path, |this, path, cx| this.fetch(path, Target::Message, cx));
            buttons = buttons.child(button("show", "Show").on_click(show));
        } else {
            buttons = buttons.children(play);
            if refs::can_open(path) {
                let open = button("open", "Open").on_click(on_click(path, Self::open));
                buttons = buttons.child(match refs::is_video(path) {
                    true => open.icon(video_icon()),
                    false => open,
                });
            }
            buttons = match file.id.clone().filter(|_| saved.is_some()) {
                Some(id) => buttons.child(
                    button("reveal", "Show in folder").on_click(move |_, _, cx| reveal(id.clone(), cx)),
                ),
                None => {
                    let save = on_click(path, |this, path, cx| this.fetch(path, Target::Downloads, cx));
                    buttons.child(button("save", "Save").on_click(save))
                }
            };
        }
        let progress = file.download.as_ref().and_then(|it| it.progress.clone());
        let is_error = matches!(file.state, State::Failed(_));
        let note = match &file.state {
            State::Busy => progress.map(|progress| (progress, theme.muted)),
            State::Failed(error) => Some((error.clone(), theme.error)),
            _ if file.is_copied => Some((COPIED.into(), theme.success)),
            _ => saved.map(|path| (saved_note(&path), theme.success)),
        };
        let label = Label { name: name.into(), is_image, menus: file.menus };
        let line = sound.and_then(|sound| sound.line(theme));
        let file = sound_box(id, label, line, note, is_error, buttons, theme);
        file.context_menu(menu).into_any_element()
    }
}

/// Opens a file that is on this computer already, or lets `fetch` download it. It does neither if the view isn't
/// `is_open` any more, since it can take a while to look.
pub fn open_copy<V: 'static>(
    source: Source,
    is_open: fn(&V) -> bool,
    cx: &mut Context<V>,
    fetch: impl FnOnce(&mut V, &mut Context<V>) + 'static,
) {
    let copies = Copies::of(cx);
    let looking = cx.background_spawn(async move { copies.ready(&source) });
    cx.spawn(async move |this, cx| {
        let path = looking.await;
        this.update(cx, |this, cx| match path {
            _ if !is_open(this) => {}
            Some(path) => {
                cx.open_with_system(&path);
                Copies::changed(cx);
            }
            None => fetch(this, cx),
        })
        .ok();
    })
    .detach();
}

/// Shows a saved file in its folder. If it is gone, its button is “Save” again.
pub fn reveal(id: String, cx: &mut App) {
    let copies = Copies::of(cx);
    cx.spawn(async move |cx| {
        let looked = copies.clone();
        cx.background_spawn(async move { looked.look() }).await;
        cx.update(|cx| {
            if let Some(path) = copies.saved(&id) {
                cx.reveal_path(&path);
            }
            Copies::changed(cx);
        });
    })
    .detach();
}

/// Looks whether the files are still there that the user opened or saved.
pub fn look(cx: &mut App) {
    let copies = Copies::of(cx);
    let looking = cx.background_spawn(async move { copies.look() });
    cx.spawn(async move |cx| {
        if looking.await {
            cx.update(Copies::changed);
        }
    })
    .detach();
}

/// What stands at the start of a file's box.
pub struct Label {
    pub name: SharedString,
    pub is_image: bool,
    /// How often its menu was opened. A tooltip that is about to come would cover the menu, and GPUI only forgets it if
    /// the text gets another id.
    pub menus: usize,
}

/// What is said of a file for a moment after it was copied.
pub const COPIED: &str = "Copied";

/// What is on a picture for a moment, where nothing moves for it.
#[derive(Clone, Copy, PartialEq)]
pub enum Sign {
    None,
    Busy,
    Copied,
}

impl Sign {
    pub fn of(is_busy: bool, is_copied: bool) -> Self {
        match (is_busy, is_copied) {
            (true, _) => Self::Busy,
            (false, true) => Self::Copied,
            (false, false) => Self::None,
        }
    }
}

/// A picture that a click opens, with a menu for a right click. While it is fetched for one of them, and if that fails,
/// a box like the one of any other file is below it.
#[expect(
    clippy::too_many_arguments,
    reason = "each is a different part of the picture, and only two places draw one"
)]
pub fn shown_picture(
    id: SharedString,
    picture: &Picture,
    label: Label,
    note: Option<(SharedString, Hsla)>,
    download: Option<&Download>,
    sign: Sign,
    open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    theme: Theme,
) -> AnyElement {
    let is_busy = sign == Sign::Busy;
    let is_slow = download.is_some_and(Download::is_slow);
    let has_box = if is_busy { is_slow } else { note.is_some() };
    let below = has_box.then(|| {
        let buttons = match is_busy {
            true => busy_buttons(&id, download, cancel, theme),
            false => file_buttons(),
        };
        let id = SharedString::from(format!("{id}-box"));
        file_box(id, label, note, !is_busy, buttons, theme)
    });
    // It is on the picture, so that nothing moves if it is there fast.
    let sign = match sign {
        Sign::Busy if !is_slow => Some(loader(12., theme.accent).into_any_element()),
        Sign::Copied => {
            let check = Icon::new(IconName::Check).xsmall().text_color(theme.success);
            let text = div().flex().items_center().gap_1().text_xs().text_color(theme.text);
            Some(text.child(check).child(COPIED).into_any_element())
        }
        Sign::Busy | Sign::None => None,
    };
    let sign =
        sign.map(|sign| div().absolute().top_2().right_2().p_1().rounded_sm().bg(theme.panel).child(sign));
    let image = img(picture.image.clone()).w(picture.size.width).h(picture.size.height).rounded_md();
    let image = div()
        .id(id)
        .relative()
        .w(picture.size.width)
        .max_w_full()
        .overflow_hidden()
        .cursor_pointer()
        .on_click(open)
        .child(image)
        .children(sign)
        .context_menu(menu);
    let column = div().flex().flex_col().items_start().gap_2().min_w_0().max_w_full();
    column.child(image).children(below).into_any_element()
}

/// A file that isn't shown itself, with what can be done with it.
pub fn file_box(
    id: SharedString,
    label: Label,
    note: Option<(SharedString, Hsla)>,
    is_error: bool,
    buttons: Div,
    theme: Theme,
) -> Stateful<Div> {
    let Label { name, is_image, menus } = label;
    let icon = if is_image { image_icon() } else { Icon::new(IconName::File) };
    let texts = div().id(("texts", menus)).child(file_name(name));
    named_box(id, icon, texts, note, is_error, buttons, theme)
}

/// A thing that a chat names in a box of its own, such as a file or a routine, with what can be done with it. `texts` has
/// its name, and gets the note below it.
pub fn named_box(
    id: SharedString,
    icon: Icon,
    texts: impl Styled + ParentElement + IntoElement,
    note: Option<(SharedString, Hsla)>,
    is_error: bool,
    buttons: Div,
    theme: Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_2()
        .w(rems(26.25))
        .max_w_full()
        .min_h(ROW_HEIGHT)
        .px_3()
        .py_1p5()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.panel)
        .child(
            // The buttons are below the name in a narrow tile.
            div()
                .flex()
                .flex_1()
                .flex_basis(rems(9.))
                .min_w_0()
                .items_center()
                .gap_3()
                .child(icon.small().text_color(theme.muted))
                .child(texts.flex_1().min_w_0().line_height(rems(1.375)).children(note.map(
                    |(note, color)| {
                        let line = div().text_xs().line_height(rems(1.125)).text_color(color);
                        // An error has to be read whole. Anything else must not take another line.
                        match is_error {
                            true => line.whitespace_normal().child(note).into_any_element(),
                            false => {
                                let line = line.id("note").truncate().child(note.clone());
                                line.tooltip(title_tooltip(note)).into_any_element()
                            }
                        }
                    },
                ))),
        )
        .child(buttons.ml_auto())
}

/// The place for the buttons of a file. It is as wide while there are none, so that nothing moves.
pub fn file_buttons() -> Div {
    div().flex().flex_none().flex_wrap().max_w_full().min_w(rems(6.)).items_center().justify_end().gap_2()
}

/// What is in the place of a file's buttons while it is fetched.
pub fn busy_buttons(
    id: &str,
    download: Option<&Download>,
    cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: Theme,
) -> Div {
    let cancel = download.filter(|it| it.is_slow).map(|_| {
        Button::new(SharedString::from(format!("cancel-{id}")))
            .xsmall()
            .ghost()
            .icon(Icon::new(IconName::Close).text_color(theme.muted))
            .tooltip("Cancel")
            .on_click(cancel)
    });
    file_buttons().child(loader(12., theme.accent)).children(cancel)
}

/// The view is only a store that the chat draws from.
impl Render for Files {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Sounds for Files {
    fn sound(&mut self) -> &mut Option<Sound> {
        &mut self.sound
    }

    fn end_fetch(&mut self, path: &str, cx: &mut Context<Self>) {
        let download = self.files.get(path).and_then(|it| it.download.as_ref());
        if download.is_some_and(Download::is_for_sound) {
            self.cancel(path, cx);
        }
    }

    fn cannot_play(&mut self, path: &str, why: SharedString) {
        if let Some(file) = self.files.get_mut(path) {
            file.state = State::Failed(why);
        }
    }
}

struct Request {
    session: Option<Session>,
    source: Source,
    /// Only if it is the user's own file that is copied or shown.
    own: Option<Own>,
    takes: Takes,
    /// The chat in the list, whose folder the copy goes to.
    owner: ChatKey,
    chat: ChatId,
    path: String,
    target: Target,
    transfer: Transfer,
}

impl Request {
    fn run(self, copies: &Copies) -> Result<Fetched> {
        if let Some(own) = &self.own {
            return match &own.path {
                Some(path) if self.target == Target::Sound => sound::read(path),
                _ => own.run(self.target, self.takes),
            };
        }
        let session = || self.session.as_ref().context(NOT_HERE);
        let is_public = self.path.starts_with("https://");
        let load = |part: &Path| {
            if is_public {
                let bytes = api::fetch_public(&self.path, MAX_IMAGE)?;
                let mut output = self.transfer.open(part)?;
                return self.transfer.copy(Some(bytes.len() as u64), &mut &bytes[..], &mut output);
            }
            // This runs again after a new login.
            session()?.run_on_file(|client| match self.transfer.open(part) {
                Ok(mut output) => {
                    let (profile, chat) = (&self.owner.profile, &self.chat);
                    client.download_file(profile, chat, &self.path, &self.transfer, &mut output)
                }
                Err(error) => Ok(Err(error)),
            })?
        };
        match self.target {
            Target::Message => {
                let bytes = if is_public {
                    api::fetch_public(&self.path, MAX_IMAGE)?
                } else {
                    session()?.run_on_file(|client| {
                        let mut bytes = Vec::new();
                        client.download(
                            &self.owner.profile,
                            &self.chat,
                            &self.path,
                            MAX_IMAGE,
                            &mut bytes,
                        )?;
                        Ok(bytes)
                    })?
                };
                Picture::decode(&bytes).map(Fetched::Picture)
            }
            Target::Program | Target::Folder => {
                copies.open(&self.source, &self.owner.id, &self.transfer, load).map(Fetched::File)
            }
            Target::Downloads => copies.save(&self.source, &self.transfer, load).map(Fetched::File),
            Target::Clipboard => {
                let read = |path: &Path| clip::read(path, self.takes);
                copies.use_file(&self.source, &self.owner.id, &self.transfer, load, read).map(Fetched::Item)
            }
            Target::Sound => copies.use_file(&self.source, &self.owner.id, &self.transfer, load, sound::read),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_saved_file_goes_on_without_its_tab() {
        let left = |target| {
            let transfer = Transfer::new();
            Download::new(transfer.clone(), target).leave();
            transfer.is_cancelled()
        };
        for target in [Target::Program, Target::Folder, Target::Clipboard, Target::Sound] {
            assert!(target.is_for_desktop() && left(target));
        }
        assert!(!Target::Downloads.is_for_desktop() && !left(Target::Downloads));
        assert!(!Target::Message.is_for_desktop(), "a picture is still there when the chat is open again");
    }
}
