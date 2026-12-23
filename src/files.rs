//! The files in a chat's messages: images are shown, and other files can be opened or saved.

use crate::{
    api::{self, Session},
    attachment::Attachment,
    picture::Picture,
    refs, store,
    theme::{Theme, image_icon, loader},
};
use anyhow::{Context as _, Result};
use gpui::{
    AnyElement, App, Context, Div, Hsla, Render, SharedString, Stateful, Window, div, img, prelude::*, rems,
};
use gpui_kit::component::{Icon, IconName, Sizable, button::Button};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};

/// The largest image that is fetched only to be shown.
const MAX_IMAGE: u64 = 25 * 1024 * 1024;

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
enum Target {
    /// It is only shown.
    Message,
    /// A private copy, which another program opens.
    Program,
    Downloads,
}

/// What came of a download.
enum Fetched {
    Picture(Picture),
    Copy(PathBuf),
    Saved(PathBuf),
}

impl Files {
    pub fn new(profile: SharedString, cx: &mut Context<Self>) -> Self {
        // The window keeps the pixels of images until it is told otherwise.
        cx.on_release(|this, cx| this.drop_pictures(cx)).detach();
        Self { session: None, profile, chat: String::new(), files: HashMap::new() }
    }

    pub fn connected(&mut self, session: Session, cx: &mut Context<Self>) {
        self.session = Some(session);
        // What failed may work now.
        self.files.retain(|_, file| !matches!(file.state, State::Failed(_)));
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
        };
        let path = path.to_owned();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { request.run() }).await;
            this.update(cx, |this, cx| {
                let Some(file) = this.files.get_mut(&path) else { return };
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
            let image = img(picture.image.clone()).w(picture.size.width).h(picture.size.height).rounded_md();
            let open = on_click(path, if is_remote { |_, path, cx| cx.open_url(path) } else { Self::open });
            return div()
                .id(id)
                .w(picture.size.width)
                .max_w_full()
                .overflow_hidden()
                .cursor_pointer()
                .on_click(open)
                .child(image)
                .into_any_element();
        }
        let is_busy = file.state == State::Busy;
        let name = match is_remote {
            true => format!("Image on {}", path.split('/').nth(2).unwrap_or_default()),
            false => refs::name(path).to_owned(),
        };
        let button = |name: &str, label: &str| {
            Button::new(SharedString::from(format!("{name}-{id}"))).xsmall().outline().label(label.to_owned())
        };
        let mut buttons = div().flex().flex_none().gap_2();
        if is_busy {
            buttons = buttons.child(loader(12., theme.accent));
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
        let note = match &file.state {
            State::Failed(error) => Some((error.clone(), theme.error)),
            _ if file.saved.is_some() => Some(("Saved in your downloads".into(), theme.success)),
            _ => None,
        };
        file_box(id, is_image, name.into(), note, buttons, theme).into_any_element()
    }
}

/// A file that isn't shown itself, with what can be done with it.
pub fn file_box(
    id: SharedString,
    is_image: bool,
    name: SharedString,
    note: Option<(SharedString, Hsla)>,
    buttons: Div,
    theme: Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_3()
        .w(rems(26.25))
        .max_w_full()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.panel)
        .child(
            if is_image { image_icon() } else { Icon::new(IconName::File) }.small().text_color(theme.muted),
        )
        .child(div().flex_1().min_w_0().child(div().truncate().child(name)).children(
            note.map(|(note, color)| div().whitespace_normal().text_xs().text_color(color).child(note)),
        ))
        .child(buttons)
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
            Target::Program => {
                let folder = store::copies_folder()?.join(self.copy_id());
                store::create_private_folder(&folder)?;
                let path = folder.join(safe_name(&self.path));
                // A copy that is already there stays whole until the new one is.
                let new = folder.join(format!(".{}", uuid::Uuid::new_v4()));
                self.write_to(&new)?;
                fs::rename(&new, &path)?;
                Ok(Fetched::Copy(path))
            }
            Target::Downloads => {
                let path = new_download(&self.path)?;
                self.write_to(&path)?;
                Ok(Fetched::Saved(path))
            }
        }
    }

    /// The same for the same file, so that opening it again replaces its copy.
    fn copy_id(&self) -> String {
        let mut hasher = DefaultHasher::new();
        (self.session.url(), &self.profile, &self.path).hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    fn write_to(&self, path: &Path) -> Result<()> {
        let result = self.session.run_on_file(|client| {
            let mut output = File::create(path)?;
            client.download(&self.profile, &self.chat, &self.path, u64::MAX, &mut output)
        });
        if result.is_err() {
            // Half a file is worse than none.
            fs::remove_file(path).ok();
        }
        result
    }
}

/// Makes a new empty file for a download.
pub fn new_download(name: &str) -> Result<PathBuf> {
    let default = || Some(dirs::home_dir()?.join("Downloads"));
    let folder = dirs::download_dir().or_else(default).context("There is no home folder.")?;
    fs::create_dir_all(&folder)?;
    free_path(&folder, &safe_name(name))
}

/// A name that any system takes and that stays in its folder.
pub fn safe_name(path: &str) -> String {
    let name = refs::name(path).replace(|it: char| it.is_control() || "<>:\"|?*".contains(it), "_");
    let name = name.trim_start_matches('.').trim_end_matches(['.', ' ']);
    if name.is_empty() { "file".into() } else { name.into() }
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
