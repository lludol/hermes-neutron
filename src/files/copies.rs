//! Where the files are that the user opened or saved. A file that he opens is a copy in the cache, in the folder of its
//! chat, which goes again: `clean.rs`. One that he saves is his, and nothing here deletes it. There is one copy of a
//! file for all tabs, and also after a restart.
//!
//! The own files of the user, which he attached to a message, never get here.

use super::{
    place::{Spot, chat_folder, is_chat_folder, numbered, split_name},
    transfer::{Transfer, cant_write},
};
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
    collections::{BTreeSet, HashMap, HashSet},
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

/// So many files can have the same name in one folder.
const MAX_NUMBER: usize = 10_000;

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

    /// The name of its copy, if no other file has it.
    pub fn file_name(&self) -> String {
        safe_name(&self.name)
    }

    /// What names it in the record. Earlier versions had a folder with this name for each file.
    pub fn id(&self) -> String {
        self.hash(&self.path)
    }

    /// Whether the other one is of the same profile, or of the same group.
    fn is_near(&self, other: &Self) -> bool {
        (&self.machine, &self.profile, &self.group) == (&other.machine, &other.profile, &other.group)
    }

    /// The hash of something in the same profile or group. It is FNV-1a, since the one of the standard library may
    /// change, and then the app wouldn't find its copies any more.
    pub(super) fn hash(&self, what: &str) -> String {
        let group = self.group.as_deref().unwrap_or_default();
        let parts = [&*self.machine, &*self.profile, group, what];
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
    pub(super) source: Source,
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
    /// The place of the copy. Without one, it is where an earlier version put it. It stays after the copy was saved, so
    /// that no other file gets the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) spot: Option<Spot>,
    /// The saved file was there the last time that the app looked, and no newer copy.
    #[serde(skip)]
    is_saved: bool,
}

impl Entry {
    fn new(source: Source) -> Self {
        let (chats, copy, saved, spot) = Default::default();
        let (shown_at, opened_at, is_moved, is_saved) = Default::default();
        Self { source, chats, shown_at, copy, opened_at, is_moved, saved, spot, is_saved }
    }

    /// The name of the copy where an earlier version put it.
    pub(super) fn name(&self) -> String {
        self.source.file_name()
    }

    /// Whether the app has put a copy into the cache, or has moved it away from there.
    pub(super) fn has_copy(&self) -> bool {
        self.copy.is_some() || self.is_moved
    }

    /// The folder and the name of the copy, computed again each time.
    pub(super) fn place(&self) -> Option<(String, &str)> {
        let spot = self.spot.as_ref().filter(|_| self.has_copy())?;
        Some((spot.folder(&self.source), &spot.name))
    }

    /// Whether anything of it was ever on this computer.
    fn is_here(&self) -> bool {
        self.has_copy() || self.saved.is_some()
    }
}

#[derive(Default)]
pub(super) struct Book {
    /// By the ids of the files.
    pub(super) entries: HashMap<String, Entry>,
    /// A part of the record was lost, so a copy that isn't in it may have been edited.
    pub(super) is_incomplete: bool,
    /// The folders of chats that the app has made, so that it knows them also after it forgot their files.
    pub(super) folders: BTreeSet<String>,
    /// Those that a file is on its way to, once for each file.
    filling: Vec<String>,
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

/// Two names that some file systems take for the same one.
fn folded(folder: &str, name: &str) -> (String, String) {
    (folder.to_lowercase(), name.to_lowercase())
}

impl Book {
    /// Whether another chat has the folder with the plain name of this id. A chat keeps the folder that it has.
    fn needs_hash(&self, source: &Source, chat: &str) -> bool {
        let spots = self.entries.values().filter_map(|it| Some((&it.source, it.spot.as_ref()?)));
        let same = spots.filter(|(_, spot)| spot.chat == *chat).collect::<Vec<_>>();
        let own = same.iter().find(|(other, _)| other.is_near(source)).map(|(_, spot)| spot.with_hash);
        own.unwrap_or_else(|| same.iter().any(|(_, spot)| !spot.with_hash))
    }

    fn folder_for(&self, source: &Source, chat: &str) -> String {
        chat_folder(source, chat, self.needs_hash(source, chat))
    }

    /// Takes a place in the folder of this chat for a copy that `taken` doesn't have. No other entry has it then, also
    /// if two files with the same name come at the same moment.
    pub(super) fn reserve(&mut self, source: &Source, chat: &str, taken: &HashSet<String>) -> Option<Spot> {
        let id = source.id();
        let with_hash = self.needs_hash(source, chat);
        let folder = chat_folder(source, chat, with_hash);
        let others = self.entries.iter().filter(|(other, _)| **other != id);
        let others = others.filter_map(|(_, it)| Some((it.spot.as_ref()?, &it.source)));
        let others = others.filter(|(spot, source)| spot.folder(source) == folder);
        let others = others.map(|(spot, _)| spot.name.to_lowercase()).collect::<HashSet<_>>();
        let is_free = |name: &String| !others.contains(&name.to_lowercase()) && !taken.contains(name);
        // One that was there before gets its name again.
        let before = self.entries.get(&id).and_then(|it| it.spot.as_ref()).filter(|it| it.chat == *chat);
        let before = before.map(|it| it.name.clone());
        let base = source.file_name();
        let names = [0].into_iter().chain(2..MAX_NUMBER).map(|count| numbered(&base, count));
        let name = before.into_iter().chain(names).find(is_free)?;
        let spot = Spot { chat: chat.to_owned().into(), name, with_hash };
        let entry = self.entries.entry(id).or_insert_with(|| Entry::new(source.clone()));
        entry.spot = Some(spot.clone());
        self.is_changed = true;
        Some(spot)
    }

    /// The ids of the files that have a place in the folder of a chat, by the folder and the name.
    pub(super) fn owners(&self) -> HashMap<(String, &str), &str> {
        self.entries.iter().filter_map(|(id, entry)| Some((entry.place()?, id.as_str()))).collect()
    }

    /// Whether a program may still write to this folder, or a file is on its way there.
    pub(super) fn needs(&self, folder: &str) -> bool {
        let is_kept = |(id, entry): (&String, &Entry)| {
            (entry.is_moved || self.busy.contains(id)) && entry.place().is_some_and(|(its, _)| its == folder)
        };
        self.filling.iter().any(|it| it == folder) || self.entries.iter().any(is_kept)
    }

    /// The folders that can have copies, besides those of earlier versions.
    pub(super) fn known_folders(&self) -> HashSet<String> {
        let places = self.entries.values().filter_map(|entry| Some(entry.place()?.0));
        self.folders.iter().cloned().chain(places).collect()
    }
}

/// Keeps the folder of a chat for a file that is on its way there.
struct Filling<'a>(&'a Copies, String);

impl Drop for Filling<'_> {
    fn drop(&mut self) {
        let mut book = self.0.book();
        if let Some(index) = book.filling.iter().position(|it| *it == self.1) {
            book.filling.swap_remove(index);
        }
    }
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

/// Two entries never have the same place. If a wrong record says so, nobody knows whose copy it is.
fn drop_shared(entries: &mut HashMap<String, Entry>) {
    let place = |entry: &Entry| entry.place().map(|(folder, name)| folded(&folder, name));
    let mut counts = HashMap::<_, usize>::new();
    for place in entries.values().filter_map(place) {
        *counts.entry(place).or_default() += 1;
    }
    for entry in entries.values_mut() {
        if place(entry).is_some_and(|it| counts.get(&it).is_some_and(|count| *count > 1)) {
            entry.spot = None;
        }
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
            // The same goes for the copy. If it isn't there, it stays as something that the app doesn't know.
            let is_whole = entry.has_copy();
            entry.spot.take_if(|spot| !is_whole || !spot.is_for(&entry.source));
            (entry.source.id(), entry)
        });
        let mut entries = entries.collect::<HashMap<_, _>>();
        drop_shared(&mut entries);
        let folders = record.as_deref().map(store::copies_folders).unwrap_or_default();
        let folders = folders.into_iter().filter(|it| is_chat_folder(it)).collect();
        let book = Book { entries, folders, is_incomplete, ..Default::default() };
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

    pub(super) fn save_record(&self) -> impl Future<Output = store::Saved> + use<> {
        let mut book = self.book();
        book.is_changed = false;
        store::save_copies(self.record.clone(), book.entries.values().cloned().collect())
    }

    /// Gives a new copy its name in the folder of the chat. What it is gets written down before that. Otherwise nobody
    /// would know after a restart that the user edited it, or whose it is.
    fn keep_copy(&self, new: &Path, source: &Source, chat: &str) -> Result<PathBuf> {
        let before = self.book().entries.get(&source.id()).cloned();
        // A program may have written to its old place meanwhile, and that isn't replaced.
        if let Some(path) = before.as_ref().and_then(|entry| self.copy_of(&source.id(), entry)) {
            fs::remove_file(new).ok();
            return Ok(path);
        }
        let kept = self.name_copy(new, source, chat);
        if kept.is_err() {
            self.change(source, |entry| {
                let before = before.unwrap_or_else(|| Entry::new(source.clone()));
                (entry.copy, entry.is_moved, entry.spot) = (before.copy, before.is_moved, before.spot);
            });
        }
        kept
    }

    fn name_copy(&self, new: &Path, source: &Source, chat: &str) -> Result<PathBuf> {
        let mut taken = HashSet::new();
        loop {
            // Until the place is known to be free, it isn't the one of the copy.
            self.change(source, |entry| (entry.copy, entry.is_moved) = (None, false));
            let (path, name) = self.free_place(source, chat, &mut taken)?;
            // It is another folder if a chat with the same id got the plain one meanwhile.
            let _filling = self.fill(source, chat)?;
            self.change(source, |entry| entry.copy = Stamp::read(new));
            block_on(self.save_record()).map_err(|why| {
                anyhow!(
                    "Can't open the file, since the app can't keep a record of it on this computer: {why}."
                )
            })?;
            match move_to_free(new, &path) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => _ = taken.insert(name),
                Err(error) => return Err(cant_write(path.parent().unwrap_or(&path).display(), error)),
            }
        }
    }

    /// Reserves a place where no file is. `taken` gets the names that something else has.
    pub(super) fn free_place(
        &self,
        source: &Source,
        chat: &str,
        taken: &mut HashSet<String>,
    ) -> Result<(PathBuf, String)> {
        let root = self.folder.as_ref().context("There is no home folder.")?;
        loop {
            let spot = self.book().reserve(source, chat, taken);
            let spot =
                spot.with_context(|| format!("There are too many files named {}.", source.file_name()))?;
            let path = root.join(spot.folder(source)).join(&spot.name);
            if fs::symlink_metadata(&path).is_err() {
                return Ok((path, spot.name));
            }
            taken.insert(spot.name);
        }
    }

    /// Makes the folder of a chat, and keeps it until the guard is dropped.
    pub(super) fn fill(&self, source: &Source, chat: &str) -> Result<(PathBuf, impl Drop + use<'_>)> {
        let root = self.folder.as_ref().context("There is no home folder.")?;
        let (name, is_new, folders) = {
            let mut book = self.book();
            let name = book.folder_for(source, chat);
            book.filling.push(name.clone());
            let is_new = book.folders.insert(name.clone());
            (name, is_new, book.folders.clone())
        };
        let filling = Filling(self, name.clone());
        if is_new {
            // Without it, the app finds the folder only by its files.
            drop(store::save_copies_folders(self.record.as_deref(), folders));
        }
        let folder = root.join(name);
        store::create_private_folder(&folder).map_err(|error| match error.downcast() {
            Ok(error) => cant_write(folder.display(), error),
            Err(error) => error,
        })?;
        if !is_folder(&folder) {
            bail!("{} is a link, so the app doesn't write there.", folder.display());
        }
        Ok((folder, filling))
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
        let book = self.book();
        let places = self.places(&source.id(), book.entries.get(&source.id())?);
        book.clipped.clone().filter(|path| places.contains(path))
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
                // After a move, a program may still write to the place of the copy as long as that is kept for it.
                let has_folder = self.folder.as_ref().is_some_and(|it| it.join(id).exists());
                let is_kept = has_folder || entry.is_moved && entry.spot.is_some();
                return !(entry.chats.is_empty() && !is_there && !is_kept);
            }
            !entry.chats.is_empty() && now.saturating_sub(entry.shown_at) < REMEMBERED * DAY
        });
        let mut book = self.book();
        let Book { entries: all, busy, .. } = &mut *book;
        all.retain(|id, entry| entries.contains_key(id) || busy.contains(id) || entry.shown_at >= now);
    }

    /// Waits until nothing else happens to a file.
    pub(super) fn begin(&self, id: &str, transfer: &Transfer) -> Result<Busy<'_>> {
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

    /// Where the copy of a file can be: where an earlier version put it, and in the folder of a chat. While the app moves
    /// it from there to here, also if that ended too early, the first one is the right one.
    fn places(&self, id: &str, entry: &Entry) -> Vec<PathBuf> {
        let Some(root) = &self.folder else { return Vec::new() };
        let place = entry.place().map(|(folder, name)| root.join(folder).join(name));
        [root.join(id).join(entry.name())].into_iter().chain(place).collect()
    }

    /// The copy that is there. It is a real file in a real folder, and no link.
    pub(super) fn copy_of(&self, id: &str, entry: &Entry) -> Option<PathBuf> {
        let is_there = |path: &PathBuf| path.parent().is_some_and(is_folder) && Stamp::read(path).is_some();
        self.places(id, entry).into_iter().find(is_there)
    }

    /// Looks where a file is. If a copy came back after it was saved, or was changed beside the saved file, a program
    /// still had the copy open. So it is newer, and not saved yet.
    fn find(&self, id: &str, entry: &Entry) -> Place {
        let copy = self.copy_of(id, entry).and_then(|path| Some((Stamp::read(&path)?, path)));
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

    /// The file for another program. `load` downloads it into the folder of this chat or group, if it isn't here.
    pub fn open(
        &self,
        source: &Source,
        chat: &str,
        transfer: &Transfer,
        load: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        self.use_file(source, chat, transfer, load, |path| Ok(path.to_owned()))
    }

    /// Like [`Self::open`], and nothing else happens to the file before `act` is done with it.
    pub fn use_file<T>(
        &self,
        source: &Source,
        chat: &str,
        transfer: &Transfer,
        load: impl FnOnce(&Path) -> Result<()>,
        act: impl FnOnce(&Path) -> Result<T>,
    ) -> Result<T> {
        let _busy = self.begin(&source.id(), transfer)?;
        let path = match self.find_source(source) {
            Place::Saved(path) | Place::Copy(path) => path,
            Place::Nowhere => {
                let (folder, _filling) = self.fill(source, chat)?;
                transfer.run(part(&folder), load, |new| self.keep_copy(new, source, chat))?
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
                self.change(source, |entry| {
                    (entry.copy, entry.is_moved) = (left, left.is_none());
                    // Its place is kept for the program that may have it open, counted from now.
                    entry.opened_at = now() as u64;
                });
                path
            }
            Place::Nowhere => save_new(folder, &name, transfer, load)?,
        };
        self.change(source, |entry| (entry.saved, entry.is_saved) = (Some(path.clone()), true));
        self.write_down();
        Ok(path)
    }
}

pub(super) fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|info| info.is_dir())
}

/// Gives a file another name on the same disk, and never replaces one. A new link does that in one step, where the file
/// system knows links. For others, it looks right before.
pub(super) fn move_to_free(file: &Path, path: &Path) -> io::Result<()> {
    match fs::hard_link(file, path) {
        Ok(()) => {
            // If this fails, the file has two names, and nothing is lost.
            fs::remove_file(file).ok();
            return Ok(());
        }
        Err(error) if matches!(error.kind(), ErrorKind::AlreadyExists | ErrorKind::NotFound) => {
            return Err(error);
        }
        Err(_) => {}
    }
    match fs::symlink_metadata(path) {
        Ok(_) => Err(ErrorKind::AlreadyExists.into()),
        Err(_) => fs::rename(file, path),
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
        place::is_id,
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
                .use_file(&source, "chat", &Transfer::new(), load, |path| clip::read(path, Takes::Files))
                .unwrap()
        };
        // A file that no chat shows goes sooner.
        kit.copies.note(&source, &"chat".into(), now() as u64);
        assert!(!kit.copies.is_here(&source.id()));
        assert_eq!(clip::path_in(&item()), Some(&*kit.cached(&source)));
        assert!(kit.copies.is_here(&source.id()));
        // It stays where the clipboard says for as long as one that was opened.
        kit.copies.clean(Rule::Due(1), now() as u64 + DAY - 60);
        assert!(kit.cached(&source).exists());
        kit.copies.clean(Rule::Due(1), now() as u64 + DAY + 60);
        assert!(!kit.cached(&source).exists());
        // There is only one download for all that is done with it, and the saved file is copied from its place.
        item();
        let saved = kit.save(&source).unwrap();
        assert_eq!(clip::path_in(&item()), Some(&*saved));
        assert_eq!(kit.loads.get(), 2);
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
    fn each_file_has_its_own_id() {
        // The copies of earlier versions are found by it, so it must never change.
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

    fn dark(folder: &str) -> Source {
        file(&format!("/srv/{folder}/1-dark.jpg"))
    }

    fn names(folder: &Path) -> Vec<String> {
        let names = fs::read_dir(folder).unwrap().map(|it| it.unwrap().file_name().into_string().unwrap());
        let mut names = names.collect::<Vec<_>>();
        names.sort();
        names
    }

    /// Changes the record while the app is closed.
    fn rewrite(kit: &mut Kit, change: impl Fn(&mut Vec<serde_json::Value>)) {
        kit.restart();
        let record = kit.root.join("state/files.json");
        let mut all = serde_json::from_str(&read(&record)).unwrap();
        change(&mut all);
        fs::write(&record, serde_json::to_vec(&all).unwrap()).unwrap();
        kit.restart();
    }

    #[test]
    fn the_files_of_a_chat_are_in_one_folder() {
        let mut kit = Kit::new();
        let id = "20261226_171408_ab12cd";
        let sources = ["a", "b", "c"].map(dark);
        let copies = sources.each_ref().map(|it| kit.open_in(it, id).unwrap());
        let folder = kit.root.join("cache").join(id);
        assert_eq!(copies, ["1-dark.jpg", "1-dark (2).jpg", "1-dark (3).jpg"].map(|name| folder.join(name)));
        // Some file systems take these for the same name.
        assert!(kit.open_in(&file("/srv/1-DARK.JPG"), id).unwrap().ends_with("1-DARK (4).JPG"));
        // A second chat that shows one of them has it from there.
        assert_eq!(kit.open_in(&sources[1], "other").unwrap(), copies[1]);
        kit.restart();
        for (source, copy) in sources.iter().zip(&copies) {
            assert_eq!(kit.copies.ready(source).as_ref(), Some(copy));
        }
        assert_eq!((kit.loads.get(), names(&kit.root.join("cache"))), (4, vec![id.to_owned()]));
        // Once a copy is gone, it gets its name again, and the others keep theirs.
        fs::remove_file(&copies[1]).unwrap();
        assert_eq!(kit.open_in(&sources[1], id).unwrap(), copies[1]);
    }

    #[test]
    fn a_group_has_a_folder_too() {
        let kit = Kit::new();
        let source = Source::in_group(&"5f0c1a52-7d3e".into(), "f1", "notes.txt");
        let copy = kit.open_in(&source, "5f0c1a52-7d3e").unwrap();
        assert_eq!(copy, kit.root.join("cache/5f0c1a52-7d3e/notes.txt"));
    }

    #[test]
    fn two_machines_never_share_a_folder() {
        let mut kit = Kit::new();
        let on = |machine: &'static str, path| Source::in_chat(&machine.into(), &"work".into(), path);
        let folder = |path: PathBuf| path.parent().unwrap().to_owned();
        for machine in ["a", "b"] {
            kit.copies.note(&on(machine, "/x.txt"), &"c1".into(), now() as u64);
        }
        let first = folder(kit.open_in(&on("a", "/x.txt"), "c1").unwrap());
        let second = folder(kit.open_in(&on("b", "/x.txt"), "c1").unwrap());
        assert!(first.ends_with("c1") && first != second);
        // Each keeps its own, also if the other one has nothing there any more.
        kit.restart();
        kit.copies.leave("a", &"work".into(), None, "c1");
        kit.copies.clean(Rule::Left, now() as u64 + DAY);
        assert!(!first.exists());
        assert_eq!(folder(kit.open_in(&on("b", "/y.txt"), "c1").unwrap()), second);
        // Both at the same moment.
        thread::scope(|scope| {
            for machine in ["c", "d", "e"] {
                let copies = &kit.copies;
                let load = |part: &Path| Ok(fs::write(part, SENT)?);
                scope.spawn(move || {
                    copies.open(&on(machine, "/x.txt"), "c2", &Transfer::new(), load).unwrap()
                });
            }
        });
        let copies = ["c", "d", "e"].map(|it| folder(kit.copies.ready(&on(it, "/x.txt")).unwrap()));
        assert_eq!(copies.iter().collect::<HashSet<_>>().len(), 3);
    }

    #[test]
    fn files_with_the_same_name_can_come_at_the_same_moment() {
        for _ in 0..10 {
            let kit = Kit::new();
            let sources = (0..12).map(|it| dark(&it.to_string())).collect::<Vec<_>>();
            thread::scope(|scope| {
                for source in &sources {
                    let copies = &kit.copies;
                    let load = |part: &Path| Ok(fs::write(part, &source.path)?);
                    scope.spawn(move || copies.open(source, "chat", &Transfer::new(), load).unwrap());
                }
            });
            for source in &sources {
                assert_eq!(read(&kit.copies.ready(source).unwrap()), source.path);
            }
            assert_eq!(names(&kit.root.join("cache/chat")).len(), 12, "and no part is left");
        }
    }

    #[test]
    fn never_takes_the_name_of_something_else() {
        let kit = Kit::new();
        let folder = kit.put("chat/1-dark.jpg", 0).parent().unwrap().to_owned();
        fs::create_dir(folder.join("1-dark (2).jpg")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("nowhere", folder.join("1-dark (3).jpg")).unwrap();
        let copy = kit.open(&dark("a")).unwrap();
        assert!(copy.ends_with(if cfg!(unix) { "1-dark (4).jpg" } else { "1-dark (3).jpg" }), "{copy:?}");
        assert_eq!(read(&folder.join("1-dark.jpg")), "old");
        // It comes between the look and the move.
        let part = folder.join("part");
        fs::write(&part, "new").unwrap();
        let error = move_to_free(&part, &folder.join("1-dark.jpg")).unwrap_err();
        assert_eq!((error.kind(), read(&part).as_str()), (ErrorKind::AlreadyExists, "new"));
        assert_eq!(read(&folder.join("1-dark.jpg")), "old");
    }

    #[test]
    fn a_long_name_gets_a_number_too() {
        let kit = Kit::new();
        let name = format!("{}.jpg", "a".repeat(251));
        let copies = ["a", "b"].map(|it| kit.open(&file(&format!("/{it}/{name}"))).unwrap());
        assert!(copies[0].ends_with(&name) && copies[1].to_str().unwrap().ends_with("aa (2).jpg"));
    }

    #[test]
    fn the_place_of_a_saved_file_stays_its_own() {
        let mut kit = Kit::new();
        let (source, other) = (dark("a"), dark("b"));
        let copy = kit.open(&source).unwrap();
        let saved = kit.save(&source).unwrap();
        kit.restart();
        // Another file with this name comes, and the program still has the first one open.
        let second = kit.open(&other).unwrap();
        assert!(second.ends_with("chat/1-dark (2).jpg"));
        fs::write(&copy, "mine").unwrap();
        assert!(kit.copies.look());
        assert_eq!((kit.copies.ready(&source), kit.copies.ready(&other)), (Some(copy), Some(second)));
        let again = kit.save(&source).unwrap();
        assert_eq!((read(&saved).as_str(), read(&again).as_str()), (SENT, "mine"));
    }

    #[test]
    fn a_wrong_place_in_the_record_leads_nowhere() {
        for name in
            ["../../precious.txt", "..", "other.jpg", "1-dark (x).jpg", ".1-dark.jpg", "", "a/1-dark.jpg"]
        {
            let mut kit = Kit::new();
            let source = dark("a");
            let copy = kit.open(&source).unwrap();
            let precious = kit.root.join("precious.txt");
            fs::write(&precious, "not of the app").unwrap();
            fs::write(copy.with_file_name("other.jpg"), "not of the app").unwrap();
            rewrite(&mut kit, |all| all[0]["spot"]["name"] = name.into());
            assert_eq!(kit.copies.ready(&source), None, "{name}");
            kit.copies.clean(Rule::All { with_edited: false }, now() as u64 + 400 * DAY);
            assert!(precious.exists() && copy.with_file_name("other.jpg").exists() && copy.exists());
        }
        // The id is only ever a part of a computed name.
        let mut kit = Kit::new();
        kit.open(&dark("a")).unwrap();
        fs::create_dir_all(kit.root.join("elsewhere")).unwrap();
        fs::write(kit.root.join("elsewhere/1-dark.jpg"), "not of the app").unwrap();
        rewrite(&mut kit, |all| all[0]["spot"]["chat"] = "../elsewhere".into());
        assert_eq!(kit.copies.ready(&dark("a")), None);
    }

    #[test]
    fn two_entries_never_have_the_same_place() {
        let mut kit = Kit::new();
        let (a, b) = (dark("a"), dark("b"));
        let copies = [&a, &b].map(|it| kit.open(it).unwrap());
        rewrite(&mut kit, |all| {
            for entry in all {
                entry["spot"]["name"] = "1-dark.jpg".into();
            }
        });
        assert_eq!((kit.copies.ready(&a), kit.copies.ready(&b)), (None, None));
        assert!(kit.open(&a).unwrap().ends_with("1-dark (3).jpg"));
        assert!(copies.iter().all(|copy| copy.exists()));
    }

    /// The version before the folders of the chats reads the record without the places. For it, no copy is there, and it
    /// looks at no folder but those with its own names.
    #[test]
    fn the_record_says_nothing_wrong_to_an_earlier_version() {
        let kit = Kit::new();
        let copy = kit.open(&file(PATH)).unwrap();
        let entry = kit.copies.book().entries.values().next().cloned().unwrap();
        let mut all = serde_json::to_value(entry).unwrap();
        let spot = all.as_object_mut().unwrap().remove("spot").unwrap();
        assert_eq!(spot, serde_json::json!({"chat": "chat", "name": "report.pdf", "with_hash": false}));
        let fields =
            ["machine", "profile", "group", "path", "name", "chats", "shown_at", "copy", "opened_at"];
        let fields = fields.into_iter().chain(["is_moved", "saved"]).collect::<HashSet<_>>();
        assert_eq!(all.as_object().unwrap().keys().map(String::as_str).collect::<HashSet<_>>(), fields);
        assert!(!is_id(copy.parent().unwrap().file_name().unwrap().to_str().unwrap()));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_without_permission_takes_nothing_away() {
        use std::os::unix::fs::PermissionsExt;
        let kit = Kit::new();
        let first = kit.open(&dark("a")).unwrap();
        let folder = first.parent().unwrap();
        let allow = |mode| fs::set_permissions(folder, PermissionsExt::from_mode(mode)).unwrap();
        allow(0o500);
        let result = kit.open(&dark("b"));
        allow(0o700);
        // Root is allowed all.
        let Err(error) = result else { return };
        assert!(error.to_string().starts_with("The app isn't allowed to write to "), "{error}");
        assert_eq!(kit.copies.ready(&dark("a")), Some(first.clone()));
        assert!(!kit.copies.is_here(&dark("b").id()));
        assert!(kit.open(&dark("b")).unwrap().ends_with("1-dark (2).jpg"));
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
        kit.open(&source).unwrap();
        // It still has the copy open that was saved, and the user has deleted the saved file.
        fs::remove_file(kit.save(&source).unwrap()).unwrap();
        let load = |part: &Path| {
            fs::write(kit.cached(&source), "mine")?;
            kit.load(part)
        };
        let copy = kit.copies.open(&source, "chat", &Transfer::new(), load).unwrap();
        assert_eq!((read(&copy).as_str(), &copy), ("mine", &kit.cached(&source)));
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
        assert!(kit.copies.open(&source, "chat", &Transfer::new(), |_| bail!("no")).is_err());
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
                scope.spawn(|| copies.open(&source, "chat", &Transfer::new(), load).unwrap());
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
        let copy = kit.open(&source).unwrap();
        assert_eq!((read(&copy).as_str(), copy.ends_with("chat/report (2).pdf")), (SENT, true));
        assert_eq!(read(&copy.with_file_name("report.pdf")), "maybe edited");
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
        std::os::unix::fs::symlink(&other, kit.root.join("cache/chat")).unwrap();
        assert!(kit.open(&source).is_err());
        assert_eq!(read(&other.join("report.pdf")), "not of the app");
        // It is no copy, so it doesn't move either.
        assert_eq!(read(&kit.save(&source).unwrap()), SENT);
        assert_eq!(read(&other.join("report.pdf")), "not of the app");
    }
}
