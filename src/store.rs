//! The files that the app keeps between launches.

use crate::{
    agents::Pins,
    board::View,
    chat::{
        ChatRef,
        resend::{Bytes, Resend},
    },
    config::Machine,
    drafts::Draft,
    groups,
    ids::ProfileId,
    layout::Layout,
    preferences::Preferences,
    seen::Seen,
    tiles::{PageKind, PageWidths, TabRef, restore, with_one_of_each},
};
use anyhow::{Context, Error, Result};
use futures::channel::oneshot;
use gpui::SharedString;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, OnceLock, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

type Work = Box<dyn FnOnce() + Send>;

/// Does `work` after all that was given before, in a thread of its own. It is done even if nobody waits for
/// the result.
fn in_order<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> oneshot::Receiver<T> {
    static QUEUE: LazyLock<mpsc::Sender<Work>> = LazyLock::new(|| {
        let (sender, queue) = mpsc::channel::<Work>();
        thread::spawn(move || queue.into_iter().for_each(|work| work()));
        sender
    });
    let (sender, result) = oneshot::channel();
    QUEUE.send(Box::new(move || _ = sender.send(work()))).ok();
    result
}

/// Whether no other copy of the app uses this state folder. Each one keeps all in memory and writes whole files, so
/// two would undo what the other saved. The system ends the lock with the app, also after a crash, so the file itself
/// says nothing and stays. If the disk knows no locks, the app opens as if it was alone.
pub fn is_alone() -> bool {
    static LOCK: OnceLock<fs::File> = OnceLock::new();
    let Some(file) = state_file("lock") else { return true };
    // One that was closed a moment ago may still be saving.
    match lock(&file, Duration::from_secs(1)) {
        Ok(lock) => LOCK.set(lock).is_ok(),
        Err(fs::TryLockError::WouldBlock) => false,
        Err(fs::TryLockError::Error(_)) => true,
    }
}

fn lock(file: &Path, patience: Duration) -> Result<fs::File, fs::TryLockError> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder).map_err(fs::TryLockError::Error)?;
    }
    let options = fs::OpenOptions::new().write(true).create(true).truncate(false).open(file);
    let (lock, start) = (options.map_err(fs::TryLockError::Error)?, Instant::now());
    loop {
        match lock.try_lock() {
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < patience => {
                thread::sleep(Duration::from_millis(50));
            }
            result => return result.map(|()| lock),
        }
    }
}

/// Waits until everything is saved.
pub async fn finish() {
    in_order(|| ()).await.ok();
}

/// The user's machines.
pub fn machines() -> Result<Option<Vec<Machine>>> {
    let file = machines_file()?;
    read(&file).with_context(|| format!("Can't read {}", file.display()))
}

pub fn save_machines(machines: Vec<Machine>) -> impl Future<Output = Result<()>> {
    let saving = in_order(move || {
        let file = machines_file()?;
        write(&file, &machines).with_context(|| format!("Can't write {}", file.display()))
    });
    async { saving.await.context("Can't save the machines.")? }
}

/// The defaults if there are none, or if they can't be read.
pub fn preferences() -> Preferences {
    config_file("preferences.json").and_then(|file| read(&file).ok().flatten()).unwrap_or_default()
}

pub fn save_preferences(preferences: Preferences) {
    save(config_file("preferences.json"), preferences);
}

/// The arrangement of the open chats. The app can do without it, and so without its errors.
pub fn layout() -> Option<Layout<TabRef>> {
    read_layout(&state_folder()?)
}

fn read_layout(folder: &Path) -> Option<Layout<TabRef>> {
    let chats: Layout<ChatRef> = read(&folder.join("layout.json")).ok()??;
    let whole = |name| read(&folder.join(name)).ok().flatten();
    let chats = chats.filter_map(|chat| Some(TabRef::Chat(chat)));
    let with_groups = restore(chats, whole("layout-groups.json"), TabRef::is_chat);
    let with_routines = restore(with_groups, whole("layout-routines.json"), |tab| !tab.is_routine());
    let with_pages = restore(with_routines, whole("layout-pages.json"), |tab| !tab.is_page());
    let with_today = restore(with_pages, whole("layout-today.json"), |tab| !tab.is_today());
    Some(with_one_of_each(with_today))
}

pub fn save_layout(layout: Layout<TabRef>) {
    write_layout(state_folder(), layout);
}

fn write_layout(folder: Option<PathBuf>, layout: Layout<TabRef>) {
    let file = |name| folder.as_ref().map(|folder| folder.join(name));
    // A version that doesn't know groups, routines, pages or Today would lose all tabs if there was one in its file.
    save(file("layout-today.json"), layout.clone());
    let layout = layout.filter_map(|tab| (!tab.is_today()).then_some(tab));
    save(file("layout-pages.json"), layout.clone());
    let layout = layout.filter_map(|tab| (!tab.is_page()).then_some(tab));
    save(file("layout-routines.json"), layout.clone());
    let layout = layout.filter_map(|tab| (!tab.is_routine()).then_some(tab));
    save(file("layout-groups.json"), layout.clone());
    save(file("layout.json"), layout.filter_map(TabRef::into_chat));
}

/// How wide the kanban board, the usage and Today were when they were closed.
pub fn page_widths() -> PageWidths {
    let widths = state_file("page-widths.json").and_then(|file| read(&file).ok().flatten());
    let mut widths: PageWidths = widths.unwrap_or_default();
    let today = state_file("today-width.json").and_then(|file| read(&file).ok().flatten());
    widths.extend(today.map(|width| (PageKind::Today, width)));
    widths
}

pub fn save_page_widths(mut widths: PageWidths) {
    // An earlier version would take none of the widths if it doesn't know one of the pages.
    if let Some(today) = widths.remove(&PageKind::Today) {
        save(state_file("today-width.json"), today);
    }
    save(state_file("page-widths.json"), widths);
}

/// Whether the kanban board is a list or has columns. The file is its own, since an earlier version reads all others. What
/// is missing, broken or from a later version is the default.
pub fn kanban_view() -> View {
    state_file("kanban-view.json").map(|file| read_kanban_view(&file)).unwrap_or_default()
}

fn read_kanban_view(file: &Path) -> View {
    read(file).ok().flatten().unwrap_or_default()
}

pub fn save_kanban_view(view: View) {
    save(state_file("kanban-view.json"), view);
}

/// When the user last saw which chat.
pub fn seen() -> Option<Seen> {
    read(&state_file("seen.json")?).ok()?
}

pub fn save_seen(seen: Seen) {
    save(state_file("seen.json"), seen);
}

/// The same for the group chats.
pub fn seen_groups() -> Option<Seen> {
    read(&state_file("seen-groups.json")?).ok()?
}

pub fn save_seen_groups(seen: Seen) {
    save(state_file("seen-groups.json"), seen);
}

/// What the app has begun with group chats, and not finished.
pub fn unfinished_groups() -> groups::Unfinished {
    groups_file().map(|file| read_groups(&file)).unwrap_or_default()
}

pub fn groups_file() -> Option<PathBuf> {
    state_file("groups.json")
}

/// What the disk has of it now, as far as this version can read it.
pub fn groups_on_disk() -> impl Future<Output = groups::Unfinished> {
    let reading = in_order(|| fs::read(groups_file()?).ok());
    async { reading.await.ok().flatten().map(|text| groups::Unfinished::read(&text).0).unwrap_or_default() }
}

/// What this version can't read of it is kept in a file of its own.
fn read_groups(file: &Path) -> groups::Unfinished {
    let Some(text) = read_or_move(file) else { return Default::default() };
    let (known, is_whole) = groups::Unfinished::read(&text);
    if !is_whole && put_aside(file, &text) {
        write(file, &known).ok();
    }
    known
}

/// Says whether exactly this is on the disk now, whatever becomes of the saves before and after it.
pub fn save_unfinished_groups(
    file: Option<PathBuf>,
    unfinished: groups::Unfinished,
) -> impl Future<Output = Saved> {
    keep(file, move || unfinished)
}

/// Where all is that couldn't be read of a file.
fn unread(file: &Path) -> PathBuf {
    let name = file.file_stem().unwrap_or_default().to_string_lossy();
    file.with_file_name(format!("{name}-unread.json"))
}

/// Keeps the text of a file that this version can't read as a whole, behind what was kept before. Returns whether that
/// worked. If not, the file stays as it is until something else is saved.
fn put_aside(file: &Path, text: &[u8]) -> bool {
    let unread = unread(file);
    let before = fs::read(&unread).unwrap_or_default();
    write_bytes(&unread, &[&before, text].concat()).is_ok()
}

/// The text of a file, if there is one. If the disk doesn't give it, the file gets another name, so that nothing is
/// saved over it.
fn read_or_move(file: &Path) -> Option<Vec<u8>> {
    match fs::read(file) {
        Ok(text) => return Some(text),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => {
            let unread = unread(file);
            let is_free = fs::symlink_metadata(&unread).is_err();
            let other = file.with_extension(format!("{}.unread", uuid::Uuid::new_v4()));
            fs::rename(file, if is_free { unread } else { other }).ok();
        }
    }
    None
}

/// The messages that Hermes may not have, though it was asked to forget those before them.
pub fn resends() -> Vec<Resend> {
    state_file("resends.json").map(|file| read_resends(&file)).unwrap_or_default()
}

/// Those that this version can't read are kept in a file of their own, with their pictures.
fn read_resends(file: &Path) -> Vec<Resend> {
    let Ok(text) = fs::read(file) else { return Vec::new() };
    let (known, is_whole) = known_resends(&text);
    if !is_whole {
        // Without a copy of them, they stay where they are until something else is saved.
        if put_aside(file, &text) {
            write(file, &known).ok();
        }
    }
    known
}

/// Those that this version can read, and whether that is all.
fn known_resends(text: &[u8]) -> (Vec<Resend>, bool) {
    let all = serde_json::from_slice::<Vec<Value>>(text).ok();
    let count = all.as_ref().map(Vec::len);
    let known = all.into_iter().flatten().filter_map(|it| serde_json::from_value(it).ok());
    let known = known.collect::<Vec<_>>();
    let is_whole = count == Some(known.len());
    (known, is_whole)
}

/// The messages that the disk has now, without those that have files only in memory.
pub fn resends_on_disk() -> impl Future<Output = Vec<Resend>> {
    let reading = in_order(|| {
        let unwritten = UNWRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
        Some(whole_resends(&fs::read(state_file("resends.json")?).ok()?, &unwritten))
    });
    async { reading.await.ok().flatten().unwrap_or_default() }
}

fn whole_resends(text: &[u8], unwritten: &Bytes) -> Vec<Resend> {
    let mut known = known_resends(text).0;
    known.retain(|it| !it.files.iter().any(|it| unwritten.iter().any(|(name, _)| *name == it.file)));
    known
}

/// New files that couldn't be written yet. They go with the next save, since nothing else has them.
static UNWRITTEN: Mutex<Bytes> = Mutex::new(Vec::new());

/// Saves them with new files, and removes the files that none of them has any more.
pub fn save_resends(resends: Vec<Resend>, new: Bytes) -> impl Future<Output = Result<()>> + use<> {
    let saving = in_order(move || {
        let mut files = UNWRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
        files.extend(new);
        files.retain(|(name, _)| resends.iter().flat_map(|it| &it.files).any(|it| it.file == *name));
        let file = state_file("resends.json").context("There is no home folder.")?;
        let result = write_resends(&file, &resends_folder()?, &resends, &files);
        if result.is_ok() {
            files.clear();
        }
        result
    });
    async {
        saving.await.context("Can't save the message.")?.context("Can't save the message on this computer")
    }
}

pub fn resend_file(name: String) -> impl Future<Output = Result<Vec<u8>>> + use<> {
    let reading = in_order(move || {
        let unwritten = UNWRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, bytes)) = unwritten.iter().find(|it| it.0 == name) {
            return Ok(bytes.to_vec());
        }
        Ok(fs::read(resends_folder()?.join(name))?)
    });
    async { reading.await? }
}

fn resends_folder() -> Result<PathBuf> {
    state_file("resends").context("There is no home folder.")
}

fn write_resends(file: &Path, folder: &Path, resends: &[Resend], new: &Bytes) -> Result<()> {
    if !new.is_empty() {
        create_private_folder(folder)?;
    }
    for (name, bytes) in new {
        write_bytes(&folder.join(name), bytes)?;
    }
    write(file, &resends)?;
    let needed = resends.iter().flat_map(|it| &it.files).map(|it| it.file.as_str()).collect::<Vec<_>>();
    let unread = fs::read(unread(file)).unwrap_or_default();
    let unread = String::from_utf8_lossy(&unread);
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_none_or(|name| !needed.contains(&name) && !unread.contains(name)) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub fn sidebar_width() -> Option<f32> {
    read(&state_file("sidebar-width")?).ok()?
}

pub fn save_sidebar_width(width: f32) {
    save(state_file("sidebar-width"), width);
}

/// Whether the user closed the pinned chats.
pub fn are_pins_closed() -> bool {
    state_file("pins-are-closed").and_then(|file| read(&file).ok().flatten()).unwrap_or(false)
}

pub fn save_pins_closed(are_closed: bool) {
    save(state_file("pins-are-closed"), are_closed);
}

/// The machines and profiles whose chats aren't listed.
pub fn hidden_profiles() -> Vec<(SharedString, ProfileId)> {
    state_file("hidden-profiles.json").and_then(|file| read(&file).ok().flatten()).unwrap_or_default()
}

pub fn save_hidden_profiles(hidden: Vec<(SharedString, ProfileId)>) {
    save(state_file("hidden-profiles.json"), hidden);
}

/// The machines, providers and profiles of the sign-ins that the user doesn't want to hear about for now.
pub fn dismissed_sign_ins() -> Vec<(SharedString, SharedString, ProfileId)> {
    state_file("dismissed-sign-ins.json").and_then(|file| read(&file).ok().flatten()).unwrap_or_default()
}

pub fn save_dismissed_sign_ins(dismissed: Vec<(SharedString, SharedString, ProfileId)>) {
    save(state_file("dismissed-sign-ins.json"), dismissed);
}

/// The machines and keys of the projects whose chats are shown.
pub fn open_projects() -> Vec<(SharedString, SharedString)> {
    state_file("open-projects.json").and_then(|file| read(&file).ok().flatten()).unwrap_or_default()
}

pub fn save_open_projects(open: Vec<(SharedString, SharedString)>) {
    save(state_file("open-projects.json"), open);
}

/// The agents that the user pinned to the bar at the left.
pub fn pinned_agents() -> Pins {
    state_file("pinned-agents.json").and_then(|file| read(&file).ok().flatten()).unwrap_or_default()
}

pub fn save_pinned_agents(pins: Pins) {
    save(state_file("pinned-agents.json"), pins);
}

/// What Hermes calls this computer.
pub fn device_id() -> Option<String> {
    read(&state_file("device-id")?).ok()?
}

pub fn save_device_id(id: String) {
    save(state_file("device-id"), id);
}

/// The keys of the user's favorite models. Until the user changes them here, they are those of the official
/// app on this computer.
pub fn favorite_models() -> Vec<String> {
    let own = config_file("favorite-models.json").and_then(|file| read(&file).ok().flatten());
    own.or_else(official_favorites).unwrap_or_default()
}

pub fn save_favorite_models(favorites: Vec<String>) {
    save(config_file("favorite-models.json"), favorites);
}

fn official_favorites() -> Option<Vec<String>> {
    let preferences: Value = read(&env::home_dir()?.join(".hermes/ui-preferences.json")).ok()??;
    // The list is itself a text of JSON.
    serde_json::from_str(preferences["values"]["hermes.desktop.favorite-models"].as_str()?).ok()
}

/// Where the copies are of files that another program opens.
pub fn copies_folder() -> Result<PathBuf> {
    Ok(folder("XDG_CACHE_HOME", ".cache").context("There is no home folder.")?.join("files"))
}

/// The record of these copies, and of the files that the user saved.
pub fn copies_file() -> Option<PathBuf> {
    state_file("files.json")
}

/// What it says, and whether something of it couldn't be read, now or at an earlier start. That is kept in a file of its
/// own.
pub fn copies<T: DeserializeOwned + Serialize>(file: &Path) -> (Vec<T>, bool) {
    let mut known = Vec::new();
    if let Some(text) = read_or_move(file) {
        let all = serde_json::from_slice::<Vec<Value>>(&text).ok();
        let count = all.as_ref().map(Vec::len);
        known.extend(all.into_iter().flatten().filter_map(|it| serde_json::from_value(it).ok()));
        if count != Some(known.len()) {
            if put_aside(file, &text) {
                write(file, &known).ok();
            }
            return (known, true);
        }
    }
    (known, unread(file).exists())
}

/// The answer matters before the app shows a new copy to anybody, see `Copies::open`. After any other lost write, the
/// record is only older. Then a copy that was edited still counts as edited, since the record has the stamp of its
/// download. One that wasn't can go earlier than it should, and is downloaded again when the user opens it.
pub fn save_copies(
    file: Option<PathBuf>,
    copies: Vec<impl Serialize + Send + 'static>,
) -> impl Future<Output = Saved> {
    // A path that JSON can't have must not take the others with it.
    keep(file, move || copies.iter().filter_map(|it| serde_json::to_value(it).ok()).collect::<Vec<_>>())
}

/// What the user wrote about tasks and didn't send. What can't be read of it is kept in a file of its own.
pub fn drafts() -> Vec<Draft> {
    state_file("drafts.json").map(|file| copies(&file).0).unwrap_or_default()
}

pub fn save_drafts(drafts: Vec<Draft>) -> impl Future<Output = Saved> + use<> {
    keep(state_file("drafts.json"), move || drafts)
}

/// The names of the folders that the app has made for these copies. The version before them doesn't know this file, and
/// so doesn't change it.
pub fn copies_folders(record: &Path) -> BTreeSet<String> {
    read(&copies_folders_file(record)).ok().flatten().unwrap_or_default()
}

pub fn save_copies_folders(
    record: Option<&Path>,
    folders: BTreeSet<String>,
) -> impl Future<Output = Saved> + use<> {
    keep(record.map(copies_folders_file), move || folders)
}

fn copies_folders_file(record: &Path) -> PathBuf {
    record.with_file_name("files-folders.json")
}

/// Makes a folder that only the user can look into.
pub fn create_private_folder(folder: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    Ok(builder.create(folder)?)
}

fn machines_file() -> Result<PathBuf> {
    config_file("machines.json").context("There is no home folder.")
}

fn config_file(name: &str) -> Option<PathBuf> {
    Some(folder("XDG_CONFIG_HOME", ".config")?.join(name))
}

fn state_file(name: &str) -> Option<PathBuf> {
    Some(state_folder()?.join(name))
}

fn state_folder() -> Option<PathBuf> {
    folder("XDG_STATE_HOME", ".local/state")
}

fn folder(variable: &str, default: &str) -> Option<PathBuf> {
    let base = env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute());
    Some(base.or_else(|| Some(env::home_dir()?.join(default)))?.join("hermes-neutron"))
}

fn read<T: DeserializeOwned>(file: &Path) -> Result<Option<T>> {
    match fs::read(file) {
        Ok(text) => Ok(Some(serde_json::from_slice(&text)?)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Saves what the app can do without, and so without its errors.
fn save(file: Option<PathBuf>, value: impl Serialize + Send + 'static) {
    if let Some(file) = file {
        drop(in_order(move || write(&file, &value).ok()));
    }
}

/// Whether something is on the disk, or why not, in words for the end of a sentence.
pub type Saved = Result<(), String>;

/// Saves what something else waits for. It is saved also if nobody waits.
fn keep<T: Serialize>(
    file: Option<PathBuf>,
    value: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = Saved> {
    let saving = in_order(move || {
        let file = file.ok_or("there is no home folder")?;
        write(&file, &value()).map_err(|error| why_unsaved(&file, &error))
    });
    async { saving.await.unwrap_or_else(|_| Err("the app is closing".into())) }
}

/// The same about the messages of `save_resends`.
pub fn why_resends_unsaved(error: &Error) -> String {
    state_file("resends.json").map_or("there is no home folder".into(), |file| why_unsaved(&file, error))
}

fn why_unsaved(file: &Path, error: &Error) -> String {
    let folder = file.parent().unwrap_or(file).display();
    match error.downcast_ref::<io::Error>().map(io::Error::kind) {
        Some(ErrorKind::StorageFull | ErrorKind::QuotaExceeded) => "the disk is full".into(),
        Some(ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
            format!("the app isn't allowed to write to {folder}")
        }
        _ => format!("writing to {folder} failed ({error:#})"),
    }
}

/// Writes a file that only the user can read. A crash leaves either the old or the new content.
fn write(file: &Path, value: &impl Serialize) -> Result<()> {
    write_bytes(file, &serde_json::to_vec_pretty(value)?)
}

fn write_bytes(file: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = file.with_extension("new");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut output = options.open(&new)?;
    output.write_all(bytes)?;
    output.sync_all()?;
    fs::rename(new, file)?;
    Ok(())
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn writes_private_files() {
        let folder = env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let file = folder.join("a/list.json");
        assert_eq!(read::<Vec<u8>>(&file).unwrap(), None);
        write(&file, &[1, 2]).unwrap();
        write(&file, &[3]).unwrap();
        assert_eq!(read::<Vec<u8>>(&file).unwrap(), Some(vec![3]));
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(&file, "not json").unwrap();
        assert!(read::<Vec<u8>>(&file).is_err());
        fs::remove_dir_all(folder).unwrap();
    }

    fn tab(text: &str) -> TabRef {
        let (kind, id) = text.split_once(':').unwrap();
        let key = serde_json::json!({"machine": "m", "profile": "default", "id": id});
        serde_json::from_value(match kind {
            "page" => serde_json::json!({"page": id}),
            "today" => serde_json::json!({"today":
                {"machine": "m", "profile": "default", "ids": [id, "old"], "first": "old", "title": "A chat"}}),
            "chat" => serde_json::json!({"key": key, "title": "A chat"}),
            _ => serde_json::json!({kind: key, "title": "Another"}),
        })
        .unwrap()
    }

    fn tabs(layout: &Option<Layout<TabRef>>) -> Vec<TabRef> {
        layout.iter().flat_map(|layout| layout.tabs().cloned()).collect()
    }

    /// The kanban board and the usage are in a file of their own, and what earlier versions read is as it was.
    #[test]
    fn the_board_and_the_usage_are_there_again_in_their_place() {
        let folder = env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let save = |layout: &Layout<TabRef>| {
            write_layout(Some(folder.clone()), layout.clone());
            futures::executor::block_on(finish());
        };
        let text = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
        let mut whole = Layout::default();
        ["chat:1", "room:a", "routine:r"].iter().for_each(|it| whole.add(tab(it)));
        whole.add_beside(tab("page:kanban"), 0.6);
        whole.add(tab("page:usage"));
        // As it is after a start, which gives new numbers to the tiles.
        let whole = whole.filter_map(Some);
        save(&whole);
        assert_eq!(read_layout(&folder), Some(whole.clone()));
        for name in ["layout.json", "layout-groups.json", "layout-routines.json"] {
            assert!(!text(name).contains("page"), "{name}");
        }
        // An earlier version ran meanwhile, and opened a chat. It knows nothing of the last file.
        let mut earlier = Layout::default();
        ["chat:1", "room:a", "routine:r", "chat:2"].iter().for_each(|it| earlier.add(tab(it)));
        let newest = text("layout-pages.json");
        save(&earlier);
        fs::write(folder.join("layout-pages.json"), &newest).unwrap();
        let read = read_layout(&folder);
        let all = ["chat:1", "room:a", "routine:r", "chat:2"].map(tab);
        assert!(all.iter().all(|it| tabs(&read).contains(it)), "{read:?}");
        assert_eq!(tabs(&read).iter().filter(|it| it.is_page()).count(), 2);
        assert_eq!(read.unwrap().shown(), Some(&tab("chat:2")));
        // The first start after the update has no such file, and one that is broken, or of a later version, takes nothing
        // else with it.
        let later = newest.replace("usage", "something new");
        for content in [None, Some("{\"root\": {\"half"), Some(&*later)] {
            fs::remove_file(folder.join("layout-pages.json")).ok();
            if let Some(content) = content {
                fs::write(folder.join("layout-pages.json"), content).unwrap();
            }
            assert_eq!(tabs(&read_layout(&folder)), all, "{content:?}");
        }
        // There is one of each, whatever the file says.
        let mut twice = Layout::default();
        ["page:kanban", "chat:1", "page:kanban"].iter().for_each(|it| twice.add(tab(it)));
        save(&twice);
        assert_eq!(tabs(&read_layout(&folder)), ["page:kanban", "chat:1"].map(tab));
        // Only the board was open, so for an earlier version nothing was.
        let mut alone = Layout::default();
        alone.add(tab("page:kanban"));
        save(&alone);
        assert_eq!(tabs(&read_layout(&folder)), [tab("page:kanban")]);
        assert_eq!(
            super::read::<Layout<ChatRef>>(&folder.join("layout.json")).unwrap().unwrap().tabs().count(),
            0
        );
        fs::remove_dir_all(folder).unwrap();
    }

    /// An earlier version would lose all tabs if it found a Today in its file, and so would one that only knows the pages.
    #[test]
    fn today_is_there_again_in_its_place() {
        let folder = env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let save = |layout: &Layout<TabRef>| {
            write_layout(Some(folder.clone()), layout.clone());
            futures::executor::block_on(finish());
        };
        let text = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
        let mut whole = Layout::default();
        whole.add(tab("chat:1"));
        whole.add_beside(tab("today:1"), 0.3);
        whole.add(tab("page:kanban"));
        let whole = whole.filter_map(Some);
        save(&whole);
        assert_eq!(read_layout(&folder), Some(whole));
        for name in ["layout.json", "layout-groups.json", "layout-routines.json", "layout-pages.json"] {
            assert!(!text(name).contains("today"), "{name}");
        }
        assert!(text("layout-pages.json").contains("kanban"));
        // An earlier version ran meanwhile, and opened a chat.
        let newest = text("layout-today.json");
        let mut earlier = Layout::default();
        ["chat:1", "page:kanban", "chat:2"].iter().for_each(|it| earlier.add(tab(it)));
        save(&earlier);
        fs::write(folder.join("layout-today.json"), &newest).unwrap();
        assert_eq!(tabs(&read_layout(&folder)), ["chat:1", "page:kanban", "chat:2", "today:1"].map(tab));
        // A file that is broken, or of a later version, takes nothing else with it.
        for content in [None, Some("{\"root\": {\"half"), Some(&*newest.replace("first", "something new"))] {
            fs::remove_file(folder.join("layout-today.json")).ok();
            if let Some(content) = content {
                fs::write(folder.join("layout-today.json"), content).unwrap();
            }
            assert_eq!(
                tabs(&read_layout(&folder)),
                ["chat:1", "page:kanban", "chat:2"].map(tab),
                "{content:?}"
            );
        }
        // There is one for each chat, whatever the file says. These two were opened under two ids of the same chat.
        let mut twice = Layout::default();
        ["today:1", "chat:1", "today:2"].iter().for_each(|it| twice.add(tab(it)));
        save(&twice);
        assert_eq!(tabs(&read_layout(&folder)), ["today:1", "chat:1"].map(tab));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_board_is_a_list_until_the_user_chooses() {
        let folder = env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let file = folder.join("kanban-view.json");
        assert_eq!(read_kanban_view(&file), View::List);
        for view in View::ALL {
            write(&file, &view).unwrap();
            assert_eq!(read_kanban_view(&file), view);
        }
        // A later version can have more of them, and a file can be broken.
        for content in ["\"timeline\"", "{\"view\": \"board\"}", "\"boa", "", "null", "7"] {
            fs::write(&file, content).unwrap();
            assert_eq!(read_kanban_view(&file), View::List, "{content}");
        }
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn says_in_plain_words_why_something_is_not_saved() {
        let say =
            |kind: ErrorKind| why_unsaved(Path::new("/state/groups.json"), &io::Error::from(kind).into());
        assert_eq!(say(ErrorKind::StorageFull), "the disk is full");
        assert_eq!(say(ErrorKind::PermissionDenied), "the app isn't allowed to write to /state");
        let no_home = save_unfinished_groups(None, groups::Unfinished::default());
        assert_eq!(futures::executor::block_on(no_home), Err("there is no home folder".into()));
    }

    #[test]
    fn only_one_copy_uses_a_folder() {
        let folder = env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let try_it = |name: &str| lock(&folder.join(name).join("lock"), Duration::ZERO);
        let first = try_it("a").unwrap();
        assert!(matches!(try_it("a"), Err(fs::TryLockError::WouldBlock)));
        assert!(try_it("b").is_ok(), "another folder is free");
        // The file stays, as after a crash, and stops nobody.
        drop(first);
        assert!(folder.join("a/lock").exists() && try_it("a").is_ok());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn one_message_that_cannot_be_read_takes_no_other_with_it() {
        let folder = env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let (file, pictures) = (folder.join("resends.json"), folder.join("resends"));
        let good = serde_json::json!({
            "chat": {"machine": "m", "profile": "p", "id": "c"}, "row": 4, "revision": 1, "message": {},
            "files": [{"name": "a.png", "file": "good"}], "is_whole": true, "is_edited": false, "sent_at": null,
        });
        let other = serde_json::json!({"text": "from another version", "files": [{"file": "other"}]});
        write(&file, &[good, other]).unwrap();
        fs::create_dir_all(&pictures).unwrap();
        ["good", "other", "old"].iter().for_each(|name| fs::write(pictures.join(name), "x").unwrap());
        let read = read_resends(&file);
        assert_eq!(read.iter().map(|it| it.row).collect::<Vec<_>>(), [4]);
        // The next one that is saved takes neither the other words away nor its picture.
        write_resends(&file, &pictures, &read, &Vec::new()).unwrap();
        let is_there = |name: &str| pictures.join(name).exists();
        assert!(is_there("good") && is_there("other") && !is_there("old"));
        let aside = || fs::read_to_string(folder.join("resends-unread.json")).unwrap_or_default();
        assert!(aside().contains("from another version"));
        // It isn't put there twice, and what is no list at all is kept too.
        assert_eq!(read_resends(&file).len(), 1);
        assert_eq!(aside().matches("from another version").count(), 1);
        fs::write(&file, "[{\"text\": \"half").unwrap();
        assert!(read_resends(&file).is_empty());
        assert!(aside().contains("half") && aside().contains("from another version"));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn one_group_that_cannot_be_read_takes_no_other_with_it() {
        let folder = env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let file = folder.join("groups.json");
        let aside = || fs::read_to_string(folder.join("groups-unread.json")).unwrap_or_default();
        let saved = |known: &groups::Unfinished| serde_json::to_value(known).unwrap();
        assert_eq!(read_groups(&file), groups::Unfinished::default());
        let good = serde_json::json!({"event": "e", "payload": {"text": "my words"}, "after": 3, "is_held": true,
            "files": 0});
        // Another version needs less, or more.
        let other = serde_json::json!({"event": "f", "payload": {"text": "other words"}});
        let all = serde_json::json!({"unsent": {"a": good, "b": other}, "seated": {"x": 1.0}, "plans": [{}]});
        write(&file, &all).unwrap();
        let known = read_groups(&file);
        let texts = &saved(&known)["unsent"];
        assert_eq!((&texts["a"]["payload"]["text"], texts["b"].is_null()), (&"my words".into(), true));
        assert_eq!(saved(&known)["seated"]["x"], 1.0);
        // It is there before anything is saved, and only once.
        assert!(aside().contains("other words"));
        assert_eq!((read_groups(&file), aside().matches("other words").count()), (known, 1));
        // The same goes for what is no JSON, and for a file that the disk doesn't give.
        fs::write(&file, "{\"unsent\": {\"half").unwrap();
        assert_eq!(read_groups(&file), groups::Unfinished::default());
        assert!(aside().contains("half") && aside().contains("other words"));
        fs::remove_file(&file).unwrap();
        fs::create_dir_all(file.join("inside")).unwrap();
        assert_eq!(read_groups(&file), groups::Unfinished::default());
        assert!(!file.exists() && aside().contains("half"));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2, "it has another name");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn keeps_a_picture_as_long_as_its_message() {
        let folder = env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        let (file, pictures) = (folder.join("resends.json"), folder.join("resends"));
        let resend: Resend = serde_json::from_value(serde_json::json!({
            "chat": {"machine": "m", "profile": "p", "id": "c"}, "row": 4, "revision": 1, "message": {},
            "files": [{"name": "a.png", "file": "a"}], "is_whole": true, "is_edited": false, "sent_at": null,
        }))
        .unwrap();
        write_resends(&file, &pictures, std::slice::from_ref(&resend), &vec![("a".into(), vec![1].into())])
            .unwrap();
        write_resends(&file, &pictures, std::slice::from_ref(&resend), &Vec::new()).unwrap();
        assert_eq!(read::<Vec<Resend>>(&file).unwrap(), Some(vec![resend.clone()]));
        let whole =
            |name: &str| whole_resends(&fs::read(&file).unwrap(), &vec![(name.into(), vec![1].into())]);
        assert_eq!(whole("b"), [resend]);
        assert!(whole("a").is_empty(), "its picture would be lost");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&pictures), mode(&pictures.join("a")), mode(&file)), (0o700, 0o600, 0o600));
        write_resends(&file, &pictures, &[], &Vec::new()).unwrap();
        assert_eq!(fs::read_dir(&pictures).unwrap().count(), 0);
        fs::remove_dir_all(folder).unwrap();
    }
}
