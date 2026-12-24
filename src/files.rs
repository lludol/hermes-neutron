//! The files in a chat's messages: images are shown, and other files can be opened or saved.

mod transfer;

pub use transfer::{Transfer, end_all};

use crate::{
    api::{self, Session},
    attachment::Attachment,
    picture::Picture,
    refs, store,
    theme::{Theme, image_icon, loader, title_tooltip},
};
use anyhow::{Context as _, Result, anyhow};
use futures::channel::oneshot;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Hsla, Rems, Render, SharedString, Stateful, Window, div, img,
    prelude::*, rems,
};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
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

pub struct Files {
    session: Option<Session>,
    profile: SharedString,
    /// The gateway's name for the chat, which decides what files it hands out.
    chat: String,
    files: HashMap<String, RemoteFile>,
}

/// What the app has of a file that a message names.
#[derive(Default)]
struct RemoteFile {
    picture: Option<Picture>,
    /// A copy on this computer that can be opened.
    copy: Option<PathBuf>,
    saved: Option<PathBuf>,
    state: State,
    download: Option<Download>,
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
        if self.target == Target::Program {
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
}

/// What came of a download.
pub enum Fetched {
    Picture(Picture),
    Copy(PathBuf),
    Saved(PathBuf),
}

impl Files {
    pub fn new(profile: SharedString, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            this.files.values().filter_map(|file| file.download.as_ref()).for_each(Download::leave);
            // The window keeps the pixels of images until it is told otherwise.
            this.drop_pictures(cx);
        })
        .detach();
        Self { session: None, profile, chat: String::new(), files: HashMap::new() }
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

    pub fn set_chat(&mut self, chat: &str) {
        self.chat = chat.to_owned();
    }

    /// Shows a file of the user, which needs no download.
    pub fn add_own(&mut self, attachment: &Attachment) {
        let file = RemoteFile {
            picture: attachment.picture.clone(),
            copy: attachment.path.clone(),
            saved: None,
            state: State::Done,
            download: None,
        };
        self.files.insert(attachment.key.clone(), file);
    }

    fn drop_pictures(&mut self, cx: &mut App) {
        for picture in self.files.drain().filter_map(|(_, file)| file.picture) {
            cx.drop_image(picture.image, None);
        }
    }

    fn fetch(&mut self, path: &str, target: Target, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let file = self.files.entry(path.to_owned()).or_default();
        if file.state == State::Busy {
            return;
        }
        file.state = State::Busy;
        let request = Request {
            session,
            profile: self.profile.to_string(),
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
        let (sender, result) = oneshot::channel();
        let run = move || _ = sender.send(request.run());
        match target {
            Target::Message => cx.background_spawn(async move { run() }).detach(),
            // It can take long, and must not keep the threads of the app from others.
            Target::Program | Target::Downloads => _ = thread::spawn(run),
        }
        cx.spawn(async move |this, cx| {
            let result = result.await.unwrap_or_else(|_| Err(anyhow!("The download failed. Try it again.")));
            this.update(cx, |this, cx| {
                let Some(file) = this.files.get_mut(&path) else { return };
                // The user may have started another one since.
                if transfer.is_cancelled() {
                    return;
                }
                file.download = None;
                file.state = State::Done;
                match result {
                    Ok(Fetched::Picture(picture)) => file.picture = Some(picture),
                    Ok(Fetched::Copy(copy)) => {
                        cx.open_with_system(&copy);
                        file.copy = Some(copy);
                    }
                    Ok(Fetched::Saved(path)) => file.saved = Some(path),
                    Err(error) => file.state = State::Failed(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn cancel(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(file) = self.files.get_mut(path) else { return };
        let Some(download) = file.download.take() else { return };
        download.cancel(cx);
        file.state = State::Done;
        cx.notify();
    }

    fn open(&mut self, path: &str, cx: &mut Context<Self>) {
        // The user's own file may have moved since.
        match self.files.get(path).and_then(|file| file.copy.as_ref()).filter(|copy| copy.exists()) {
            Some(copy) => cx.open_with_system(copy),
            None => self.fetch(path, Target::Program, cx),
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
        let Some(file) = self.files.get(path) else { return div().into_any_element() };
        let id = SharedString::from(format!("{}-{}-{path}", id.0, id.1));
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
            let name = refs::name(path).to_owned().into();
            let (download, is_busy) = (file.download.as_ref(), file.state == State::Busy);
            return shown_picture(id, picture, name, note, download, is_busy, open, cancel, theme);
        }
        let is_busy = file.state == State::Busy;
        let name = match is_remote {
            true => format!("Image on {}", path.split('/').nth(2).unwrap_or_default()),
            false => refs::name(path).to_owned(),
        };
        let button = |name: &str, label: &str| {
            Button::new(SharedString::from(format!("{name}-{id}"))).xsmall().outline().label(label.to_owned())
        };
        let mut buttons = file_buttons();
        if is_busy {
            buttons = busy_buttons(&id, file.download.as_ref(), on_click(path, Self::cancel), theme);
        } else if is_remote {
            let show = on_click(path, |this, path, cx| this.fetch(path, Target::Message, cx));
            buttons = buttons.child(button("show", "Show").on_click(show));
        } else {
            if refs::can_open(path) {
                buttons = buttons.child(button("open", "Open").on_click(on_click(path, Self::open)));
            }
            buttons = match file.saved.clone() {
                Some(saved) => buttons.child(
                    button("reveal", "Show in folder")
                        .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&saved))),
                ),
                None => {
                    let save = on_click(path, |this, path, cx| this.fetch(path, Target::Downloads, cx));
                    buttons.child(button("save", "Save").on_click(save))
                }
            };
        }
        let progress = file.download.as_ref().and_then(|it| it.progress.clone());
        let note = match &file.state {
            State::Busy => progress.map(|progress| (progress, theme.muted)),
            State::Failed(error) => Some((error.clone(), theme.error)),
            _ if file.saved.is_some() => Some(("Saved in your downloads".into(), theme.success)),
            _ => None,
        };
        file_box(id, is_image, name.into(), note, is_busy, buttons, theme).into_any_element()
    }
}

/// A picture that a click opens. While it is fetched for that, and if that fails, a box like the one of any
/// other file is below it.
#[allow(clippy::too_many_arguments)]
pub fn shown_picture(
    id: SharedString,
    picture: &Picture,
    name: SharedString,
    note: Option<(SharedString, Hsla)>,
    download: Option<&Download>,
    is_busy: bool,
    open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: Theme,
) -> AnyElement {
    let is_slow = download.is_some_and(Download::is_slow);
    let has_box = if is_busy { is_slow } else { note.is_some() };
    let below = has_box.then(|| {
        let buttons = match is_busy {
            true => busy_buttons(&id, download, cancel, theme),
            false => file_buttons(),
        };
        let id = SharedString::from(format!("{id}-box"));
        file_box(id, true, name, note, is_busy, buttons, theme)
    });
    // It is on the picture, so that nothing moves if it is there fast.
    let wait = (is_busy && !is_slow).then(|| {
        div().absolute().top_2().right_2().p_1().rounded_sm().bg(theme.panel).child(loader(12., theme.accent))
    });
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
        .children(wait);
    let column = div().flex().flex_col().items_start().gap_2().min_w_0().max_w_full();
    column.child(image).children(below).into_any_element()
}

/// A file that isn't shown itself, with what can be done with it.
pub fn file_box(
    id: SharedString,
    is_image: bool,
    name: SharedString,
    note: Option<(SharedString, Hsla)>,
    is_busy: bool,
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
                .child(
                    if is_image { image_icon() } else { Icon::new(IconName::File) }
                        .small()
                        .text_color(theme.muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().line_height(rems(1.375)).child(name))
                        .children(note.map(|(note, color)| {
                            let line = div().text_xs().line_height(rems(1.125)).text_color(color);
                            // Only progress changes all the time, and must not take another line.
                            match is_busy {
                                true => {
                                    let line = line.id("progress").truncate().child(note.clone());
                                    line.tooltip(title_tooltip(note)).into_any_element()
                                }
                                false => line.whitespace_normal().child(note).into_any_element(),
                            }
                        })),
                ),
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

struct Request {
    session: Session,
    profile: String,
    chat: String,
    path: String,
    target: Target,
    transfer: Transfer,
}

impl Request {
    fn run(self) -> Result<Fetched> {
        match self.target {
            Target::Message => {
                let bytes = if self.path.starts_with("https://") {
                    api::fetch_public(&self.path, MAX_IMAGE)?
                } else {
                    self.session.run_on_file(|client| {
                        let mut bytes = Vec::new();
                        client.download(&self.profile, &self.chat, &self.path, MAX_IMAGE, &mut bytes)?;
                        Ok(bytes)
                    })?
                };
                Picture::decode(&bytes).map(Fetched::Picture)
            }
            target => {
                let load = |part: &Path| {
                    // This runs again after a new login.
                    self.session.run_on_file(|client| match self.transfer.open(part) {
                        Ok(mut output) => {
                            let (profile, chat) = (&self.profile, &self.chat);
                            client.download_file(profile, chat, &self.path, &self.transfer, &mut output)
                        }
                        Err(error) => Ok(Err(error)),
                    })?
                };
                store_file(target, &self.copy_id(), &self.path, &self.transfer, load)
            }
        }
    }

    /// The same for the same file, so that opening it again replaces its copy.
    fn copy_id(&self) -> String {
        let mut hasher = DefaultHasher::new();
        (self.session.url(), &self.profile, &self.path).hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }
}

/// Puts a file that the user asked for where it belongs. `load` writes it under a hidden name into the same
/// folder, and it gets its own name only when it is whole. The id is the same for the same file, so that
/// opening it again replaces its copy.
pub fn store_file(
    target: Target,
    id: &str,
    name: &str,
    transfer: &Transfer,
    load: impl FnOnce(&Path) -> Result<()>,
) -> Result<Fetched> {
    let name = safe_name(name);
    let part = |folder: &Path| folder.join(format!(".hermes-{}.part", uuid::Uuid::new_v4()));
    if target == Target::Downloads {
        let default = || Some(dirs::home_dir()?.join("Downloads"));
        let folder = dirs::download_dir().or_else(default).context("There is no home folder.")?;
        fs::create_dir_all(&folder)?;
        return transfer.run(part(&folder), load, |new| keep(new, &folder, &name)).map(Fetched::Saved);
    }
    let folder = store::copies_folder()?.join(safe_name(id));
    store::create_private_folder(&folder)?;
    let path = folder.join(name);
    // A copy that is already there stays whole until the new one is.
    transfer.run(part(&folder), load, |new| Ok(fs::rename(new, &path)?))?;
    Ok(Fetched::Copy(path))
}

/// A name that any system takes and that stays in its folder.
pub fn safe_name(path: &str) -> String {
    let name = refs::name(path).replace(|it: char| it.is_control() || "<>:\"|?*".contains(it), "_");
    let name = name.trim_start_matches('.').trim_end_matches(['.', ' ']);
    if name.is_empty() { "file".into() } else { name.into() }
}

/// Gives a file its name in the folder, or a similar one if that is taken.
fn keep(file: &Path, folder: &Path, name: &str) -> Result<PathBuf> {
    let path = free_path(folder, name)?;
    if let Err(error) = fs::rename(file, &path) {
        fs::remove_file(&path).ok();
        return Err(error).with_context(|| format!("Can't write to {}", folder.display()));
    }
    Ok(path)
}

/// Makes a new empty file, so that no other file is replaced.
fn free_path(folder: &Path, name: &str) -> Result<PathBuf> {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) => (stem, format!(".{extension}")),
        None => (name, String::new()),
    };
    for count in 0..1000 {
        let name = if count == 0 { name.to_owned() } else { format!("{stem} ({count}){extension}") };
        let path = folder.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).with_context(|| format!("Can't write to {}", folder.display())),
        }
    }
    anyhow::bail!("There are too many files named {name}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe() {
        assert_eq!(
            ["/a/b.txt", "/a/..", "/x/.a?b.", r"C:\d\e.f"].map(safe_name),
            ["b.txt", "file", "a_b", "e.f"]
        );
    }

    #[test]
    fn never_replaces_a_file() {
        let folder = std::env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&folder).unwrap();
        let names = [0; 3].map(|_| free_path(&folder, "a.txt").unwrap().file_name().unwrap().to_owned());
        assert_eq!(names, ["a.txt", "a (1).txt", "a (2).txt"]);
        fs::remove_dir_all(folder).unwrap();
    }
}
