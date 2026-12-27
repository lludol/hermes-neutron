//! Where the files are that the user opened or saved. A file that he opens is a copy in the cache, which goes again:
//! `clean.rs`. One that he saves is his, and nothing here deletes it. There is one copy of a file for all tabs, and
//! also after a restart.
//!
//! The own files of the user, which he attached to a message, never get here.

use super::transfer::{Transfer, cant_write};
use crate::{
    ago::now,
    ids::{ProfileId, RoomId},
    refs, store,
};
use anyhow::{Context as _, Result, anyhow, bail};
use futures::executor::block_on;
use gpui::{App, BorrowAppContext, Global, SharedString};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, UNIX_EPOCH},
};

/// The folder in the downloads that saved files go to.
const SAVED: &str = "Hermes";

/// Many files that are shown at nearly the same time are written down once.
const SAVE_DELAY: Duration = Duration::from_secs(1);

const DAY: u64 = 24 * 60 * 60;

/// How long the app remembers which chats show a file that isn't here, in days. It is only for the copy that another of
/// these chats may get.
const REMEMBERED: u64 = 90;

/// A file of Hermes. The same file has the same one in all chats of a profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    machine: SharedString,
    profile: ProfileId,
    /// Only for a file of a group, which its id alone names: two connections can lead to the same one.
    #[serde(default)]
    group: Option<RoomId>,
    /// The path on the machine, or the id of the file in the group.
    path: String,
    name: String,
}

impl Source {
    pub fn in_chat(machine: &SharedString, profile: &ProfileId, path: &str) -> Self {
        let (machine, profile) = (machine.clone(), profile.clone());
        // What follows the path of an address on the web isn't a part of the name.
        let place = if path.starts_with("https://") { path.split(['?', '#']).next() } else { None };
        let name = refs::name(place.unwrap_or(path)).to_owned();
        Self { machine, profile, group: None, path: path.to_owned(), name }
    }

    pub fn in_group(group: &RoomId, id: &str, name: &str) -> Self {
        let (machine, profile, group) = (SharedString::default(), ProfileId::default(), Some(group.clone()));
        Self { machine, profile, group, path: id.to_owned(), name: name.to_owned() }
    }

    #[cfg(test)]
    pub fn file_name(&self) -> String {
        safe_name(&self.name)
    }

    /// The name of its folder in the cache. The hash is FNV-1a, since the one of the standard library may change, and
    /// then the app wouldn't find its copies any more.
    pub fn id(&self) -> String {
        let group = self.group.as_deref().unwrap_or_default();
        let parts = [&*self.machine, &*self.profile, group, &*self.path];
        // No text has this byte, so the parts can't run into each other.
        let bytes = parts.iter().flat_map(|part| part.bytes().chain([0xff]));
        let hash = bytes.fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        format!("{hash:016x}")
    }
}

/// What says whether a file was changed: its size, and when it was written, in nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stamp {
    pub size: u64,
    pub changed: u64,
}

impl Stamp {
    pub fn new(info: &fs::Metadata) -> Self {
        let changed = info.modified().ok().and_then(|it| it.duration_since(UNIX_EPOCH).ok());
        Self { size: info.len(), changed: changed.map_or(0, |it| it.as_nanos() as u64) }
    }

    /// Of a real file. What a link leads to isn't a copy of this app.
    pub fn read(path: &Path) -> Option<Self> {
        fs::symlink_metadata(path).ok().filter(fs::Metadata::is_file).map(|info| Self::new(&info))
    }
}

/// What the app remembers of a file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    #[serde(flatten)]
    source: Source,
    /// The chats that showed it, or its group.
    pub(super) chats: Vec<SharedString>,
    #[serde(default)]
    shown_at: u64,
    /// The copy in the cache, as it was after the download. Without it, the app doesn't know what is there.
    #[serde(default)]
    pub(super) copy: Option<Stamp>,
    #[serde(default)]
    pub(super) opened_at: u64,
    /// The copy was saved, and nothing stayed in its place. A program may still write there.
    #[serde(default)]
    pub(super) is_moved: bool,
    #[serde(default)]
    saved: Option<PathBuf>,
    /// The saved file was there the last time that the app looked, and no newer copy.
    #[serde(skip)]
    is_saved: bool,
}

impl Entry {
    fn new(source: Source) -> Self {
        let (chats, copy, saved) = Default::default();
        let (shown_at, opened_at, is_moved, is_saved) = Default::default();
        Self { source, chats, shown_at, copy, opened_at, is_moved, saved, is_saved }
    }

    /// The name of the copy.
    pub(super) fn name(&self) -> String {
        safe_name(&self.source.name)
    }

    /// Whether anything of it was ever on this computer.
    fn is_here(&self) -> bool {
        self.copy.is_some() || self.is_moved || self.saved.is_some()
    }
}

#[derive(Default)]
pub(super) struct Book {
    /// By the ids of the files.
    pub(super) entries: HashMap<String, Entry>,
    /// A part of the record was lost, so a copy that isn't in it may have been edited.
    pub(super) is_incomplete: bool,
    /// The files that are being downloaded, moved or deleted. Only who has put one here touches its copy.
    busy: HashSet<String>,
    /// Something isn't written down yet.
    is_changed: bool,
    /// A cleaning after chats that were left is about to start.
    pub(super) is_leaving: bool,
    /// Why files couldn't be deleted the last time.
    pub(super) problem: Option<SharedString>,
    /// The file that the app gave to the clipboard last. Another program may have replaced it there since.
    clipped: Option<PathBuf>,
}

pub struct Copies {
    /// The folder of the copies, and the one of the saved files. There is none without a home folder.
    pub(super) folder: Option<PathBuf>,
    downloads: Option<PathBuf>,
    record: Option<PathBuf>,
    book: Mutex<Book>,
    /// A file isn't busy any more.
    free: Condvar,
}

struct Shared(Arc<Copies>);

impl Global for Shared {}

/// Holds a file, until it is dropped.
pub(super) struct Busy<'a>(&'a Copies, String);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.book().busy.remove(&self.1);
        self.0.free.notify_all();
    }
}

/// Where a file is now.
#[derive(Debug, PartialEq)]
enum Place {
    Saved(PathBuf),
    Copy(PathBuf),
    Nowhere,
}

impl Copies {
    /// Has to come before anything asks for them.
    pub fn init(cx: &mut App) {
        cx.set_global(Shared(Arc::new(Self::new(
            store::copies_folder().ok(),
            saved_folder().ok(),
            store::copies_file(),
        ))));
    }

    pub fn of(cx: &App) -> Arc<Self> {
        cx.global::<Shared>().0.clone()
    }

    /// Calls `act` each time when something may have changed.
    pub fn observe<V: 'static>(cx: &mut gpui::Context<V>, act: fn(&mut V, &mut gpui::Context<V>)) {
        cx.observe_global::<Shared>(act).detach();
    }

    /// Lets all that shows files draw again.
    pub fn changed(cx: &mut App) {
        cx.update_global::<Shared, _>(|_, _| ());
    }

    pub(super) fn new(folder: Option<PathBuf>, downloads: Option<PathBuf>, record: Option<PathBuf>) -> Self {
        let (entries, is_incomplete) = record.as_deref().map(store::copies).unwrap_or_default();
        let entries = entries.into_iter().map(|mut entry: Entry| {
            // Only a file that the app itself has put there.
            let name = entry.name();
            entry.saved.take_if(|path| !is_saved_as(path, downloads.as_deref(), &name));
            entry.is_saved = entry.saved.is_some();
            (entry.source.id(), entry)
        });
        let book = Book { entries: entries.collect(), is_incomplete, ..Default::default() };
        Self { folder, downloads, record, book: Mutex::new(book), free: Condvar::new() }
    }

    /// It is only held for a moment, and never while a file is read, written or deleted.
    pub(super) fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes down what the app knows, for the next launch.
    pub fn write_down(&self) {
        drop(self.save_record());
    }

    fn save_record(&self) -> impl Future<Output = store::Saved> + use<> {
        let mut book = self.book();
        book.is_changed = false;
        store::save_copies(self.record.clone(), book.entries.values().cloned().collect())
    }

    /// Writes down what a new copy is, before it has its name. Without that, nobody would know after a restart that the
    /// user edited it, and it would be deleted.
    fn note_copy(&self, source: &Source, copy: Option<Stamp>) -> Result<()> {
        let mut before = Default::default();
        self.change(source, |entry| {
            before = (entry.copy, entry.is_moved);
            (entry.copy, entry.is_moved) = (copy, false);
        });
        block_on(self.save_record()).map_err(|why| {
            self.change(source, |entry| (entry.copy, entry.is_moved) = before);
            anyhow!("Can't open the file, since the app can't keep a record of it on this computer: {why}.")
        })
    }

    /// Does so before the app ends, if something is new.
    pub fn finish(&self) {
        let is_changed = self.book().is_changed;
        if is_changed {
            self.write_down();
        }
    }

    /// The place of a saved file, as far as the app knows. This may be asked for each frame.
    pub fn saved(&self, id: &str) -> Option<PathBuf> {
        let book = self.book();
        book.entries.get(id).filter(|entry| entry.is_saved).and_then(|entry| entry.saved.clone())
    }

    /// Whether the file is on this computer, as far as the app knows. It doesn't look at the disk.
    pub fn is_here(&self, id: &str) -> bool {
        self.book().entries.get(id).is_some_and(|entry| entry.is_saved || entry.copy.is_some())
    }

    pub fn set_clipped(&self, path: &Path) {
        self.book().clipped = Some(path.to_owned());
    }

    /// The place of the copy in the cache, if that is what the clipboard got last.
    pub fn clipped(&self, source: &Source) -> Option<PathBuf> {
        let copy = self.folder.as_ref()?.join(source.id()).join(safe_name(&source.name));
        self.book().clipped.clone().filter(|path| *path == copy)
    }

    /// Whether a file is in the cache. Its folder is never shown to the user.
    pub fn has(&self, path: &Path) -> bool {
        self.folder.as_ref().is_some_and(|folder| path.starts_with(folder))
    }

    /// Remembers that a chat or group shows a file, so that its copy stays as long as one of them does.
    pub fn show(self: &Arc<Self>, source: &Source, chat: &SharedString, cx: &App) {
        if !self.note(source, chat, now() as u64) {
            return;
        }
        let this = self.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.write_down();
        })
        .detach();
    }

    /// Returns whether this is the first thing that has to be written down.
    pub(super) fn note(&self, source: &Source, chat: &SharedString, now: u64) -> bool {
        let mut book = self.book();
        let entry = book.entries.entry(source.id()).or_insert_with(|| Entry::new(source.clone()));
        let is_new = !entry.chats.contains(chat);
        if is_new {
            entry.chats.push(chat.clone());
        }
        if !is_new && now.saturating_sub(entry.shown_at) < DAY {
            return false;
        }
        entry.shown_at = now;
        !std::mem::replace(&mut book.is_changed, true)
    }

    /// A chat was archived or deleted, or a group was deleted. What only it had goes with the next cleaning.
    pub(super) fn leave(&self, machine: &str, profile: &ProfileId, group: Option<&RoomId>, chat: &str) {
        let mut book = self.book();
        for entry in book.entries.values_mut() {
            let source = &entry.source;
            let is_near = &*source.machine == machine && source.profile == *profile;
            if is_near && source.group.as_ref() == group {
                entry.chats.retain(|it| it != chat);
            }
        }
        book.entries.retain(|_, entry| !entry.chats.is_empty() || entry.is_here());
        book.is_changed = true;
    }

    /// Forgets what no chat shows any more and isn't on this computer.
    pub(super) fn forget_old(&self, now: u64) {
        let mut entries = self.book().entries.clone();
        entries.retain(|id, entry| {
            if entry.is_here() {
                let is_there = self.find(id, entry) != Place::Nowhere;
                // After a move, a program may still write to the place of the copy as long as its folder is there.
                let has_folder = self.folder.as_ref().is_some_and(|it| it.join(id).exists());
                return !(entry.chats.is_empty() && !is_there && !has_folder);
            }
            !entry.chats.is_empty() && now.saturating_sub(entry.shown_at) < REMEMBERED * DAY
        });
        let mut book = self.book();
        let Book { entries: all, busy, .. } = &mut *book;
        all.retain(|id, entry| entries.contains_key(id) || busy.contains(id) || entry.shown_at >= now);
    }

    /// Waits until nothing else happens to a file.
    fn begin(&self, id: &str, transfer: &Transfer) -> Result<Busy<'_>> {
        let mut book = self.book();
        while book.busy.contains(id) {
            transfer.check()?;
            let waited = self.free.wait_timeout(book, Duration::from_millis(200));
            book = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        book.busy.insert(id.to_owned());
        Ok(Busy(self, id.to_owned()))
    }

    /// The same without waiting.
    pub(super) fn try_begin(&self, id: &str) -> Option<Busy<'_>> {
        self.book().busy.insert(id.to_owned()).then(|| Busy(self, id.to_owned()))
    }

    fn change(&self, source: &Source, change: impl FnOnce(&mut Entry)) {
        let mut book = self.book();
        change(book.entries.entry(source.id()).or_insert_with(|| Entry::new(source.clone())));
        book.is_changed = true;
    }

    /// Looks where a file is. If a copy came back after it was saved, or was changed beside the saved file, a program
    /// still had the copy open. So it is newer, and not saved yet.
    fn find(&self, id: &str, entry: &Entry) -> Place {
        let folder = self.folder.as_ref().map(|folder| folder.join(id));
        let folder = folder.filter(|it| fs::symlink_metadata(it).is_ok_and(|info| info.is_dir()));
        let copy = folder.map(|folder| folder.join(entry.name()));
        let copy = copy.and_then(|path| Some((Stamp::read(&path)?, path)));
        let saved = entry.saved.clone().filter(|path| path.is_file());
        match (copy, saved) {
            (Some((stamp, _)), Some(saved)) if entry.copy == Some(stamp) => Place::Saved(saved),
            (Some((_, copy)), _) => Place::Copy(copy),
            (None, Some(saved)) => Place::Saved(saved),
            (None, None) => Place::Nowhere,
        }
    }

    fn find_source(&self, source: &Source) -> Place {
        let id = source.id();
        let entry = self.book().entries.get(&id).cloned().unwrap_or_else(|| Entry::new(source.clone()));
        let place = self.find(&id, &entry);
        if let Some(entry) = self.book().entries.get_mut(&id) {
            entry.is_saved = matches!(place, Place::Saved(_));
        }
        place
    }

    /// Looks again at all files that were on this computer. Returns whether something else has to be drawn.
    pub fn look(&self) -> bool {
        let entries = self.book().entries.clone();
        let here = entries.into_iter().filter(|(_, entry)| entry.is_here());
        let found = here.map(|(id, entry)| {
            let is_saved = matches!(self.find(&id, &entry), Place::Saved(_));
            (id, entry, is_saved)
        });
        let found = found.collect::<Vec<_>>();
        let mut book = self.book();
        let mut has_changed = false;
        for (id, old, is_saved) in found {
            let is_busy = book.busy.contains(&id);
            let Some(entry) = book.entries.get_mut(&id) else { continue };
            // What happened meanwhile knows it better.
            if !is_busy && (&entry.saved, entry.copy) == (&old.saved, old.copy) {
                has_changed |= std::mem::replace(&mut entry.is_saved, is_saved) != is_saved;
            }
        }
        has_changed
    }

    /// The file for another program, if it is here. This counts as a use of it.
    pub fn ready(&self, source: &Source) -> Option<PathBuf> {
        let _busy = self.try_begin(&source.id())?;
        let (Place::Saved(path) | Place::Copy(path)) = self.find_source(source) else { return None };
        self.change(source, |entry| entry.opened_at = now() as u64);
        self.write_down();
        Some(path)
    }

    /// The file for another program. `load` downloads it, if it isn't here.
    pub fn open(
        &self,
        source: &Source,
        transfer: &Transfer,
        load: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        self.use_file(source, transfer, load, |path| Ok(path.to_owned()))
    }

    /// Like [`Self::open`], and nothing else happens to the file before `act` is done with it.
    pub fn use_file<T>(
        &self,
        source: &Source,
        transfer: &Transfer,
        load: impl FnOnce(&Path) -> Result<()>,
        act: impl FnOnce(&Path) -> Result<T>,
    ) -> Result<T> {
        let _busy = self.begin(&source.id(), transfer)?;
        let path = match self.find_source(source) {
            Place::Saved(path) | Place::Copy(path) => path,
            Place::Nowhere => {
                let folder = self.folder.as_ref().context("There is no home folder.")?.join(source.id());
                store::create_private_folder(&folder).map_err(|error| match error.downcast() {
                    Ok(error) => cant_write(folder.display(), error),
                    Err(error) => error,
                })?;
                if !fs::symlink_metadata(&folder).is_ok_and(|info| info.is_dir()) {
                    bail!("{} is a link, so the app doesn't write there.", folder.display());
                }
                let path = folder.join(safe_name(&source.name));
                transfer.run(part(&folder), load, |new| {
                    // A program may have written there meanwhile, and that isn't replaced.
                    if Stamp::read(&path).is_none() {
                        // Its new name changes neither its size nor its time.
                        self.note_copy(source, Stamp::read(new))?;
                        return fs::rename(new, &path).map_err(|error| cant_write(folder.display(), error));
                    }
                    fs::remove_file(new).ok();
                    Ok(())
                })?;
                path
            }
        };
        self.change(source, |entry| entry.opened_at = now() as u64);
        self.write_down();
        act(&path)
    }

    /// Puts the file into the downloads. The copy moves there as it is, and only without one, `load` downloads it.
    pub fn save(
        &self,
        source: &Source,
        transfer: &Transfer,
        load: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        let _busy = self.begin(&source.id(), transfer)?;
        let folder = self.downloads.as_ref().context("There is no home folder.")?;
        let name = safe_name(&source.name);
        let path = match self.find_source(source) {
            // Another tab has saved it.
            Place::Saved(path) => return Ok(path),
            Place::Copy(copy) => {
                let (path, left) = move_file(&copy, folder, &name, transfer)?;
                self.change(source, |entry| (entry.copy, entry.is_moved) = (left, left.is_none()));
                path
            }
            Place::Nowhere => save_new(folder, &name, transfer, load)?,
        };
        self.change(source, |entry| (entry.saved, entry.is_saved) = (Some(path.clone()), true));
        self.write_down();
        Ok(path)
    }
}

/// The folder for the files that the user saves.
pub fn saved_folder() -> Result<PathBuf> {
    let downloads = dirs::download_dir().or_else(|| Some(dirs::home_dir()?.join("Downloads")));
    Ok(downloads.context("There is no home folder.")?.join(SAVED))
}

/// The last two names of a folder.
pub fn folder_name(folder: &Path) -> String {
    let names = folder.components().map(|it| it.as_os_str().to_string_lossy()).collect::<Vec<_>>();
    names[names.len().saturating_sub(2)..].join("/")
}

/// Says where a file was saved.
pub fn saved_note(path: &Path) -> SharedString {
    format!("Saved in {}", path.parent().map(folder_name).unwrap_or_default()).into()
}

/// Lets `load` write a new file, which gets its name in the folder only when it is whole. No other file is replaced.
pub fn save_new(
    folder: &Path,
    name: &str,
    transfer: &Transfer,
    load: impl FnOnce(&Path) -> Result<()>,
) -> Result<PathBuf> {
    fs::create_dir_all(folder).map_err(|error| cant_write(folder.display(), error))?;
    transfer.run(part(folder), load, |new| give_name(new, folder, &safe_name(name)))
}

/// Moves a copy into a folder. Returns its new place, and what stayed at the old one if that couldn't be removed.
fn move_file(
    copy: &Path,
    folder: &Path,
    name: &str,
    transfer: &Transfer,
) -> Result<(PathBuf, Option<Stamp>)> {
    transfer.check()?;
    fs::create_dir_all(folder).map_err(|error| cant_write(folder.display(), error))?;
    match give_name(copy, folder, name) {
        Ok(path) => Ok((path, None)),
        Err(error) if is_other_disk(&error) => copy_over(copy, folder, name, transfer),
        Err(error) => Err(error),
    }
}

fn is_other_disk(error: &anyhow::Error) -> bool {
    error.downcast_ref::<io::Error>().is_some_and(|it| it.kind() == ErrorKind::CrossesDevices)
}

/// Moves a copy to another file system. The old file is only removed when the new one is whole and on the disk.
fn copy_over(
    copy: &Path,
    folder: &Path,
    name: &str,
    transfer: &Transfer,
) -> Result<(PathBuf, Option<Stamp>)> {
    let before = Stamp::read(copy).context("The opened file isn't there any more. Try it again.")?;
    let write = |part: &Path| {
        let mut input = File::open(copy).context("Can't read the opened file")?;
        let mut output = transfer.open(part)?;
        transfer.copy(Some(before.size), &mut input, &mut output)?;
        output.sync_all().map_err(|error| cant_write("the file", error))
    };
    let path = transfer.run(part(folder), write, |new| {
        if Stamp::read(copy) != Some(before) {
            bail!("The file was changed while it was saved. Try it again.");
        }
        give_name(new, folder, name)
    })?;
    let left = fs::remove_file(copy).is_err().then_some(before);
    Ok((path, left))
}

/// A hidden name for a file that isn't whole yet.
fn part(folder: &Path) -> PathBuf {
    folder.join(format!(".hermes-{}.part", uuid::Uuid::new_v4()))
}

pub(super) fn is_part(name: &str) -> bool {
    name.starts_with(".hermes-") && name.ends_with(".part")
}

/// A name that any system takes and that stays in its folder.
pub fn safe_name(path: &str) -> String {
    let name = refs::name(path).replace(|it: char| it.is_control() || "<>:\"|?*".contains(it), "_");
    let name = name.trim_start_matches('.').trim_end_matches(['.', ' ']);
    if name.is_empty() { "file".into() } else { name.into() }
}

/// Gives a file its name in the folder, or a similar one if that is taken.
fn give_name(file: &Path, folder: &Path, name: &str) -> Result<PathBuf> {
    let path = free_path(folder, name)?;
    if let Err(error) = fs::rename(file, &path) {
        fs::remove_file(&path).ok();
        return Err(cant_write(folder.display(), error));
    }
    Ok(path)
}

/// The name without its ending, and the ending with its dot.
fn split_name(name: &str) -> (&str, &str) {
    name.rfind('.').map_or((name, ""), |dot| name.split_at(dot))
}

/// Makes a new empty file, so that no other file is replaced.
fn free_path(folder: &Path, name: &str) -> Result<PathBuf> {
    let (stem, extension) = split_name(name);
    for count in 0..1000 {
        let name = if count == 0 { name.to_owned() } else { format!("{stem} ({count}){extension}") };
        let path = folder.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(cant_write(folder.display(), error)),
        }
    }
    bail!("There are too many files named {name}.")
}

/// Whether the app would have saved a file with this name there.
fn is_saved_as(path: &Path, folder: Option<&Path>, name: &str) -> bool {
    let (stem, extension) = split_name(name);
    let file = path.file_name().and_then(|it| it.to_str()).unwrap_or_default();
    let count = file.strip_prefix(stem).and_then(|it| it.strip_suffix(extension));
    let is_count = |it: &str| it.parse::<u16>().is_ok();
    let is_name = |count: &str| {
        count.is_empty() || count.strip_prefix(" (").and_then(|it| it.strip_suffix(')')).is_some_and(is_count)
    };
    folder.is_some() && path.parent() == folder && count.is_some_and(is_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::kit::{Kit, SENT, edit, file, read};
    use crate::files::{
        clean::Rule,
        clip::{self, Takes},
    };
    use std::thread;

    const PATH: &str = "/srv/out/report.pdf";

    #[test]
    fn a_copied_file_counts_as_used() {
        let kit = Kit::new();
        let source = file(PATH);
        let load = |part: &Path| kit.load(part);
        let item = || {
            kit.copies
                .use_file(&source, &Transfer::new(), load, |path| clip::read(path, Takes::Files))
                .unwrap()
        };
        // A file that no chat shows goes sooner.
        kit.copies.note(&source, &"chat".into(), now() as u64);
        assert!(!kit.copies.is_here(&source.id()));
        assert_eq!(clip::path_in(&item()), Some(&*kit.cached(&source)));
        assert!(kit.copies.is_here(&source.id()) && kit.copies.has(&kit.cached(&source)));
        // It stays where the clipboard says for as long as one that was opened.
        kit.copies.clean(Rule::Due(1), now() as u64 + DAY - 60);
        assert!(kit.cached(&source).exists());
        kit.copies.clean(Rule::Due(1), now() as u64 + DAY + 60);
        assert!(!kit.cached(&source).exists());
        // There is only one download for all that is done with it, and the saved file is copied from its place.
        item();
        let saved = kit.save(&source).unwrap();
        assert_eq!(clip::path_in(&item()), Some(&*saved));
        assert!(kit.loads.get() == 2 && !kit.copies.has(&saved));
    }

    #[test]
    fn knows_whether_the_clipboard_has_a_copy() {
        let kit = Kit::new();
        let (source, other) = (file(PATH), file("/srv/out/other.pdf"));
        let copy = kit.open(&source).unwrap();
        assert_eq!(kit.copies.clipped(&source), None);
        kit.copies.set_clipped(&copy);
        assert_eq!((kit.copies.clipped(&source), kit.copies.clipped(&other)), (Some(copy), None));
        // The saved file stays where it is.
        kit.copies.set_clipped(&kit.save(&source).unwrap());
        assert_eq!(kit.copies.clipped(&source), None);
    }

    #[test]
    fn an_image_on_the_web_has_a_plain_name() {
        let names = ["https://a.example/b/c.png?w=2&x=/y#z", "https://a.example/c.png", "/srv/c?#1.png"];
        assert_eq!(names.map(|it| file(it).file_name()), ["c.png", "c.png", "c_#1.png"]);
        // Two sizes of it are still two files.
        assert_ne!(file("https://a.example/c.png?w=1").id(), file("https://a.example/c.png?w=2").id());
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(
            ["/a/b.txt", "/a/..", "/x/.a?b.", r"C:\d\e.f"].map(safe_name),
            ["b.txt", "file", "a_b", "e.f"]
        );
    }

    #[test]
    fn the_record_of_earlier_versions_stays_the_same() {
        let record = concat!(
            r#"[{"machine":"m","profile":"work","group":null,"path":"/srv/a.txt","name":"a.txt","chats":["c1"],"#,
            r#""shown_at":1,"copy":{"size":2,"changed":3},"opened_at":4,"is_moved":false,"saved":"/home/a.txt"},"#,
            r#"{"machine":"","profile":"","group":"r1","path":"f1","name":"b.txt","chats":["r1"],"#,
            r#""shown_at":1,"copy":null,"opened_at":0,"is_moved":false,"saved":null}]"#,
        );
        let read: Vec<Entry> = serde_json::from_str(record).unwrap();
        assert_eq!(serde_json::to_string(&read).unwrap(), record);
    }

    #[test]
    fn never_replaces_a_file() {
        let kit = Kit::new();
        let names = [0; 3].map(|_| free_path(&kit.root, "a.txt").unwrap().file_name().unwrap().to_owned());
        assert_eq!(names, ["a.txt", "a (1).txt", "a (2).txt"]);
    }

    #[test]
    fn each_file_has_its_own_folder() {
        // Copies are found by it after an update of the app, so it must never change.
        assert_eq!(file(PATH).id(), "0e574cfa3fe77b29");
        let [a, b, c] = ["a", "b", "ab"].map(SharedString::from);
        let in_chat = |machine: &SharedString, chat: &SharedString, path| {
            Source::in_chat(machine, &ProfileId::new(chat.clone()), path)
        };
        let ids = [
            in_chat(&a, &b, "/x"),
            in_chat(&c, &"".into(), "/x"),
            in_chat(&b, &a, "/x"),
            in_chat(&a, &b, "/y"),
            Source::in_group(&RoomId::new(a.clone()), "/x", "x"),
        ];
        assert_eq!(ids.iter().map(Source::id).collect::<HashSet<_>>().len(), ids.len());
    }

    #[test]
    fn a_file_is_downloaded_once() {
        let kit = Kit::new();
        let source = file(PATH);
        let copy = kit.open(&source).unwrap();
        assert_eq!((copy.clone(), read(&copy).as_str()), (kit.cached(&source), SENT));
        assert_eq!(kit.open(&source).unwrap(), copy);
        assert_eq!(kit.copies.saved(&source.id()), None);
        // It moves, and then it is the saved one that opens.
        let saved = kit.save(&source).unwrap();
        assert_eq!(saved, kit.root.join("downloads/Hermes/report.pdf"));
        assert!(!copy.exists() && read(&saved) == SENT);
        assert_eq!(kit.copies.saved(&source.id()).as_ref(), Some(&saved));
        assert_eq!(kit.open(&source).unwrap(), saved);
        assert_eq!(kit.save(&source).unwrap(), saved, "another tab doesn't save it twice");
        assert_eq!(kit.loads.get(), 1);
        // Another file with this name.
        let other = kit.save(&file("/srv/other/report.pdf")).unwrap();
        assert_eq!(other, kit.root.join("downloads/Hermes/report (1).pdf"));
        assert_eq!(kit.open(&file("/srv/other/report.pdf")).unwrap(), other);
        assert_eq!(kit.loads.get(), 2);
    }

    #[test]
    fn it_is_known_after_a_restart() {
        let mut kit = Kit::new();
        let (opened, kept) = (file(PATH), file("/srv/out/kept.pdf"));
        let copy = kit.open(&opened).unwrap();
        let saved = kit.save(&kept).unwrap();
        kit.restart();
        assert_eq!(kit.copies.saved(&kept.id()).as_ref(), Some(&saved));
        assert_eq!(kit.copies.ready(&opened), Some(copy.clone()));
        assert_eq!((kit.open(&opened).unwrap(), kit.open(&kept).unwrap()), (copy, saved));
        assert_eq!(kit.loads.get(), 2);
    }

    #[test]
    fn what_is_gone_is_downloaded_again() {
        let kit = Kit::new();
        let source = file(PATH);
        fs::remove_file(kit.open(&source).unwrap()).unwrap();
        assert_eq!(kit.copies.ready(&source), None);
        kit.open(&source).unwrap();
        assert_eq!(kit.loads.get(), 2);
        let saved = kit.save(&source).unwrap();
        fs::remove_file(&saved).unwrap();
        assert!(kit.copies.saved(&source.id()).is_some(), "nobody has looked yet");
        assert!(kit.copies.look() && !kit.copies.look());
        assert_eq!(kit.copies.saved(&source.id()), None);
        assert_eq!(kit.save(&source).unwrap(), saved);
        assert_eq!(kit.loads.get(), 3);
        // The user puts it back.
        fs::rename(&saved, kit.root.join("aside")).unwrap();
        kit.copies.look();
        fs::rename(kit.root.join("aside"), &saved).unwrap();
        assert!(kit.copies.look());
        assert_eq!(kit.copies.saved(&source.id()), Some(saved));
    }

    #[test]
    fn an_edited_copy_is_saved_as_it_is() {
        let kit = Kit::new();
        let source = file(PATH);
        edit(&kit.open(&source).unwrap(), "mine");
        assert_eq!(read(&kit.open(&source).unwrap()), "mine");
        assert_eq!(read(&kit.save(&source).unwrap()), "mine");
        assert_eq!(kit.loads.get(), 1);
    }

    #[test]
    fn what_a_program_writes_after_the_move_is_not_lost() {
        let kit = Kit::new();
        let source = file(PATH);
        let copy = kit.open(&source).unwrap();
        let saved = kit.save(&source).unwrap();
        // Its folder is still there, so that the program can write.
        fs::write(&copy, "mine").unwrap();
        assert!(kit.copies.look());
        assert_eq!(kit.copies.saved(&source.id()), None, "it can be saved again");
        assert_eq!(kit.open(&source).unwrap(), copy);
        let second = kit.save(&source).unwrap();
        assert_eq!((read(&saved).as_str(), read(&second).as_str()), (SENT, "mine"));
        assert_eq!(second, kit.root.join("downloads/Hermes/report (1).pdf"));
        assert_eq!(kit.open(&source).unwrap(), second);
        assert_eq!(kit.loads.get(), 1);
    }

    #[test]
    fn a_program_that_writes_during_the_download_wins() {
        let kit = Kit::new();
        let source = file(PATH);
        let load = |part: &Path| {
            fs::write(kit.cached(&source), "mine")?;
            kit.load(part)
        };
        let copy = kit.copies.open(&source, &Transfer::new(), load).unwrap();
        assert_eq!(read(&copy), "mine");
        assert_eq!(fs::read_dir(copy.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_copy_moves_to_another_disk() {
        let kit = Kit::new();
        let source = file(PATH);
        let copy = kit.open(&source).unwrap();
        let folder = kit.root.join("disk");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("report.pdf"), "of the user").unwrap();
        let (path, left) = copy_over(&copy, &folder, "report.pdf", &Transfer::new()).unwrap();
        assert_eq!((path.clone(), left), (folder.join("report (1).pdf"), None));
        assert!(!copy.exists() && read(&path) == SENT);
        assert_eq!(read(&folder.join("report.pdf")), "of the user");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2, "no part is left");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_moves_to_a_real_other_disk() {
        use std::os::unix::fs::MetadataExt;
        let mut kit = Kit::new();
        let disk = Path::new("/dev/shm").join(kit.root.file_name().unwrap());
        let device = |path: &Path| fs::metadata(path).unwrap().dev();
        if fs::create_dir(&disk).is_err() {
            return;
        }
        if device(&disk) != device(&kit.root) {
            let record = Some(kit.root.join("state/files.json"));
            kit.copies = Copies::new(Some(kit.root.join("cache")), Some(disk.join("Hermes")), record);
            let source = file(PATH);
            let copy = kit.open(&source).unwrap();
            let saved = kit.save(&source).unwrap();
            assert_eq!((saved.clone(), read(&saved).as_str()), (disk.join("Hermes/report.pdf"), SENT));
            assert!(!copy.exists() && kit.loads.get() == 1);
        }
        fs::remove_dir_all(disk).unwrap();
    }

    #[test]
    fn a_failed_move_keeps_the_copy() {
        let kit = Kit::new();
        let source = file(PATH);
        let copy = kit.open(&source).unwrap();
        // A file is where the folder should be.
        fs::write(kit.root.join("downloads"), "").unwrap();
        let error = kit.save(&source).unwrap_err().to_string();
        assert!(error.starts_with("Can't write to ") && error.ends_with("Hermes"), "{error}");
        assert_eq!(read(&copy), SENT);
        assert_eq!(kit.copies.saved(&source.id()), None);
        // Neither does one that is cancelled, or whose file changes meanwhile.
        let transfer = Transfer::new();
        transfer.cancel();
        assert!(kit.copies.save(&source, &transfer, |part| kit.load(part)).is_err());
        assert!(copy_over(&copy, &kit.root, "a.pdf", &transfer).is_err());
        assert!(copy.exists() && !kit.root.join("a.pdf").exists());
        fs::remove_file(kit.root.join("downloads")).unwrap();
        kit.save(&source).unwrap();
        assert_eq!(kit.loads.get(), 1);
    }

    /// If it could be opened, the user could edit it, and after a restart nobody would know that.
    #[test]
    fn opens_no_new_copy_that_it_can_not_record() {
        let mut kit = Kit::new();
        let source = file(PATH);
        // A file is where the folder of the record should be.
        fs::write(kit.root.join("state"), "").unwrap();
        let error = kit.open(&source).unwrap_err().to_string();
        assert!(error.starts_with("Can't open the file, since the app can't keep a record of it"), "{error}");
        assert!(!kit.cached(&source).exists());
        fs::remove_file(kit.root.join("state")).unwrap();
        let copy = kit.open(&source).unwrap();
        assert_eq!((read(&copy).as_str(), kit.loads.get()), (SENT, 2));
        // What is lost later takes nothing from the user.
        futures::executor::block_on(store::finish());
        fs::rename(kit.root.join("state"), kit.root.join("aside")).unwrap();
        fs::write(kit.root.join("state"), "").unwrap();
        edit(&copy, "my notes");
        assert_eq!(kit.open(&source).unwrap(), copy, "it is there, so it can still be opened");
        futures::executor::block_on(store::finish());
        fs::remove_file(kit.root.join("state")).unwrap();
        fs::rename(kit.root.join("aside"), kit.root.join("state")).unwrap();
        kit.restart();
        kit.copies.clean(crate::files::clean::Rule::Due(7), now() as u64 + 30 * DAY);
        assert_eq!(read(&copy), "my notes");
    }

    #[test]
    fn a_failed_download_leaves_nothing() {
        let kit = Kit::new();
        let source = file(PATH);
        assert!(kit.copies.open(&source, &Transfer::new(), |_| bail!("no")).is_err());
        assert!(!kit.cached(&source).exists());
        assert!(kit.copies.save(&source, &Transfer::new(), |_| bail!("no")).is_err());
        assert_eq!(fs::read_dir(kit.root.join("downloads/Hermes")).unwrap().count(), 0);
    }

    #[test]
    fn two_tabs_download_a_file_once() {
        let kit = Kit::new();
        let (copies, source) = (&kit.copies, file(PATH));
        let loads = std::sync::atomic::AtomicUsize::new(0);
        let load = |part: &Path| {
            loads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            thread::sleep(Duration::from_millis(50));
            Ok(fs::write(part, SENT)?)
        };
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| copies.open(&source, &Transfer::new(), load).unwrap());
                scope.spawn(|| copies.save(&source, &Transfer::new(), load).unwrap());
            }
        });
        assert_eq!(loads.into_inner(), 1);
        assert_eq!(fs::read_dir(kit.root.join("downloads/Hermes")).unwrap().count(), 1);
    }

    #[test]
    fn a_wrong_record_is_not_trusted() {
        let mut kit = Kit::new();
        let (source, other) = (file(PATH), file("/srv/out/b.pdf"));
        kit.save(&source).unwrap();
        kit.save(&other).unwrap();
        kit.copies.finish();
        futures::executor::block_on(store::finish());
        let record = kit.root.join("state/files.json");
        let outside = kit.root.join("report.pdf");
        fs::write(&outside, "not of the app").unwrap();
        let mut all: Vec<serde_json::Value> = serde_json::from_str(&read(&record)).unwrap();
        let index = all.iter().position(|it| it["path"] == PATH).unwrap();
        all[index]["saved"] = outside.display().to_string().into();
        all.push(serde_json::json!({"path": 7}));
        fs::write(&record, serde_json::to_vec(&all).unwrap()).unwrap();
        kit.restart();
        assert_eq!(kit.copies.saved(&source.id()), None);
        assert!(kit.copies.saved(&other.id()).is_some(), "the others stay");
        for broken in ["", "{", "{}", "[1, null]"] {
            fs::write(&record, broken).unwrap();
            kit.restart();
            assert_eq!(kit.copies.book().entries.len(), 0);
        }
        // What is there without a record isn't replaced.
        fs::create_dir_all(kit.cached(&source).parent().unwrap()).unwrap();
        fs::write(kit.cached(&source), "maybe edited").unwrap();
        assert_eq!(read(&kit.open(&source).unwrap()), "maybe edited");
    }

    #[test]
    fn knows_where_it_saves() {
        let is_ours = |path: &str, name| is_saved_as(Path::new(path), Some(Path::new("/d/Hermes")), name);
        assert!(is_ours("/d/Hermes/a.b.txt", "a.b.txt") && is_ours("/d/Hermes/a.b (12).txt", "a.b.txt"));
        assert!(is_ours("/d/Hermes/a (1)", "a"));
        for wrong in ["/d/a.txt", "/d/Hermes/b.txt", "/d/Hermes/a (x).txt", "/d/Hermes/x/a.txt", "a.txt"] {
            assert!(!is_ours(wrong, "a.txt"), "{wrong}");
        }
        assert_eq!(
            saved_note(Path::new("/home/me/Téléchargements/Hermes/a.txt")),
            "Saved in Téléchargements/Hermes"
        );
    }

    #[cfg(unix)]
    #[test]
    fn never_writes_through_a_link() {
        let kit = Kit::new();
        let (source, other) = (file(PATH), kit.root.join("other"));
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("report.pdf"), "not of the app").unwrap();
        fs::create_dir_all(kit.root.join("cache")).unwrap();
        std::os::unix::fs::symlink(&other, kit.root.join("cache").join(source.id())).unwrap();
        assert!(kit.open(&source).is_err());
        assert_eq!(read(&other.join("report.pdf")), "not of the app");
        // It is no copy, so it doesn't move either.
        assert_eq!(read(&kit.save(&source).unwrap()), SENT);
        assert_eq!(read(&other.join("report.pdf")), "not of the app");
    }
}
