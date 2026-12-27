//! Deletes copies of files that the user opened: after some time, with their last chat, and when he says so. All of it
//! goes through [`what_goes`], and nothing outside of the folder of the copies is ever deleted.
//!
//! It decides for each file alone, so that one that goes takes no other with it. A copy that was changed since its
//! download is the work of the user, and so is any file that the app doesn't know in the folder of a chat. Only he
//! deletes these, with “Clear now”.

use super::{
    copies::{Book, Copies, Entry, Stamp, is_folder, is_part},
    place::{is_beside, is_id, is_litter},
    transfer,
};
use crate::{
    ago::now,
    chat::ChatKey,
    ids::{ProfileId, RoomId},
    preferences::Preferences,
};
use gpui::{App, AppContext, SharedString};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    io::{self, ErrorKind},
    path::Path,
    time::Duration,
};

const DAY: u64 = 24 * 60 * 60;

/// What was written or opened just now, in seconds. A program may still be loading it, or another app writing it.
const RECENT: u64 = 10 * 60;

/// The app does more important things first when it starts.
const START_DELAY: Duration = Duration::from_secs(5);

/// How often it looks whether a day is over. A timer doesn't count the time that the computer sleeps.
const TICK: Duration = Duration::from_secs(60 * 60);

/// Many chats that are deleted at nearly the same time are one cleaning.
const LEAVE_DELAY: Duration = Duration::from_millis(500);

/// A folder of the cache: one of a chat or group, or one that an earlier version made for one file.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Found {
    pub(super) name: String,
    /// When something in it got or lost its name, in nanoseconds.
    changed: u64,
    pub(super) files: Vec<(String, Stamp)>,
    /// Downloads that ended with the app.
    parts: Vec<(String, Stamp)>,
    /// The names of what is no file, such as a link or a folder.
    others: Vec<String>,
}

/// Which copies go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rule {
    /// Those that weren't opened for this many days, and those of [`Rule::Left`].
    Due(u64),
    /// Those that no chat has any more.
    Left,
    /// All, if the user wants that also those that were edited.
    All { with_edited: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// It is as Hermes sent it.
    Same,
    /// It was changed, or a program put it beside a copy.
    Edited,
    /// It is as Hermes sent it, but something is beside it that may belong to it.
    Beside,
    /// Nobody knows whose it is, or the lost part of the record may have said that it was edited.
    Unsure,
    /// The app has no record of it. It is from an earlier version, since only that had a folder for each file.
    Unknown,
    /// The rest of a download.
    Part,
    /// It is only a folder with nothing in it.
    Empty,
}

impl Kind {
    /// Whether only the user deletes it.
    fn stays(self) -> bool {
        matches!(self, Self::Edited | Self::Beside | Self::Unsure)
    }
}

/// A file that goes, or an empty folder.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Goes {
    folder: String,
    file: Option<(String, Stamp)>,
    kind: Kind,
    /// Whether the question names it, if it is one that stays otherwise.
    is_named: bool,
}

impl Goes {
    /// Whether this is what was meant before. What was beside it may be gone since, but nothing may have come.
    fn is_still(&self, before: &Self) -> bool {
        let is_alone_now = (before.kind, self.kind) == (Kind::Beside, Kind::Same);
        (&self.folder, &self.file) == (&before.folder, &before.file)
            && (self.kind == before.kind || is_alone_now)
    }
}

/// What the settings say of the copies.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    pub size: u64,
    pub files: usize,
    pub edited: usize,
    pub unknown: usize,
}

/// What “Clear now” would delete, for the question before it. Nothing else goes then.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clearing {
    /// What goes in any case, and what goes if the user wants that also the edited files do.
    unedited: Vec<Goes>,
    all: Vec<Goes>,
    /// How many files go in any case, and the size of all that does.
    pub files: usize,
    pub size: u64,
    /// How many of these files the app has no record of.
    pub unknown: usize,
    /// The names of the edited files that can go, the last changed first.
    pub edited: Vec<String>,
    /// The app doesn't know of all of these whether they were edited.
    pub is_unsure: bool,
}

/// The ids of the copies in the folders of chats, by the folder and the name: [`Book::owners`].
type Owners<'a> = HashMap<(String, &'a str), &'a str>;

/// What the app thinks of a file.
struct Judged<'a> {
    file: &'a (String, Stamp),
    kind: Kind,
    /// The file that this is a copy of.
    entry: Option<&'a Entry>,
    is_named: bool,
}

/// Looks at each file of a folder.
fn judge<'a>(folder: &'a Found, book: &'a Book, owners: &Owners<'_>) -> Vec<Judged<'a>> {
    let is_old = is_id(&folder.name);
    let of_old = book.entries.get(&folder.name).filter(|entry| is_old && entry.has_copy());
    let entry = |name: &str| match is_old {
        true => of_old.filter(|entry| entry.name() == name),
        false => owners.get(&(folder.name.clone(), name)).and_then(|id| book.entries.get(*id)),
    };
    let entries = folder.files.iter().map(|(name, _)| entry(name)).collect::<Vec<_>>();
    let files = || folder.files.iter().zip(&entries);
    let strangers =
        files().filter(|(_, entry)| entry.is_none()).map(|((name, _), _)| name).collect::<Vec<_>>();
    // In a folder for one file, all belongs to it.
    let belongs = |other: &str, copy: &str| is_old || is_beside(other, copy);
    let judged = files().map(|(file, entry)| {
        let (name, stamp) = file;
        let has_stranger = || strangers.iter().any(|other| belongs(other, name));
        let has_other = || folder.others.iter().any(|other| belongs(other, name));
        let has_copy = || files().any(|((copy, _), entry)| entry.is_some() && belongs(name, copy));
        let kind = match entry {
            None if is_old && of_old.is_none() && !book.is_incomplete => Kind::Unknown,
            None if book.is_incomplete || !has_copy() => Kind::Unsure,
            None => Kind::Edited,
            Some(entry) if entry.copy != Some(*stamp) => Kind::Edited,
            Some(_) if has_stranger() || has_other() => Kind::Beside,
            Some(_) => Kind::Same,
        };
        // What is beside a copy stands for it, if it is a file.
        let is_named = kind.stays() && (kind != Kind::Beside || !has_stranger());
        Judged { file, kind, entry: *entry, is_named }
    });
    judged.collect()
}

/// Decides what is deleted, and is the only place that does. `book` has the record.
pub(super) fn what_goes(found: &[Found], book: &Book, rule: Rule, now: u64) -> Vec<Goes> {
    let owners = book.owners();
    found.iter().flat_map(|folder| goes_of(folder, book, &owners, rule, now)).collect()
}

fn goes_of(folder: &Found, book: &Book, owners: &Owners<'_>, rule: Rule, now: u64) -> Vec<Goes> {
    // A time after now is one of a wrong clock.
    let is_recent = |time: u64| now.abs_diff(time) < RECENT;
    let is_old = |time: u64, days: u64| now.saturating_sub(time) >= days * DAY;
    let seconds = |nanoseconds: u64| nanoseconds / 1_000_000_000;
    // What an earlier version did with its folder says something of the file in it. In the folder of a chat, it can be
    // about any of its files.
    let of_old = book.entries.get(&folder.name).filter(|_| is_id(&folder.name));
    let times = folder.files.iter().map(|(_, stamp)| stamp.changed).chain([folder.changed]);
    let changed_at = seconds(times.max().unwrap_or(0));
    let goes = |file: Option<&(String, Stamp)>, kind, is_named| Goes {
        folder: folder.name.clone(),
        file: file.cloned(),
        kind,
        is_named,
    };
    let files = judge(folder, book, owners).into_iter().filter(|Judged { file, kind, entry, .. }| {
        let opened_at = entry.or(of_old).map_or(0, |entry| entry.opened_at);
        let touched_at = if is_id(&folder.name) { changed_at } else { seconds(file.1.changed) };
        let is_left = *kind == Kind::Same && entry.is_some_and(|entry| entry.chats.is_empty());
        let is_due = |days| match kind {
            Kind::Same if opened_at > 0 => is_old(opened_at, days),
            Kind::Same | Kind::Unknown => is_old(opened_at.max(touched_at), days),
            _ => false,
        };
        let is_chosen = match rule {
            Rule::Due(days) => is_left || is_due(days),
            Rule::Left => is_left,
            Rule::All { with_edited } => with_edited || !kind.stays(),
        };
        is_chosen && !is_recent(opened_at.max(touched_at))
    });
    let files = files.map(|it| goes(Some(it.file), it.kind, it.is_named));
    let parts = folder.parts.iter().filter(|(_, stamp)| !is_recent(seconds(stamp.changed)));
    let mut all = files.chain(parts.map(|part| goes(Some(part), Kind::Part, false))).collect::<Vec<_>>();
    // A program may still save a moved file where it was, so an empty folder only goes by its age.
    let is_empty = folder.files.is_empty() && folder.parts.is_empty() && folder.others.is_empty();
    if let (true, Rule::Due(days)) = (is_empty, rule) {
        let opened_at = of_old.map_or(0, |entry| entry.opened_at);
        if is_old(opened_at.max(changed_at), days) && !is_recent(changed_at) && !book.needs(&folder.name) {
            all.push(goes(None, Kind::Empty, false));
        }
    }
    all
}

fn clearing(found: &[Found], book: &Book, now: u64) -> Clearing {
    let goes = |with_edited| what_goes(found, book, Rule::All { with_edited }, now);
    let mut clearing = Clearing { unedited: goes(false), all: goes(true), ..Default::default() };
    for Goes { file, kind, .. } in &clearing.unedited {
        clearing.files += usize::from(matches!(kind, Kind::Same | Kind::Unknown));
        clearing.unknown += usize::from(*kind == Kind::Unknown);
        clearing.size += file.as_ref().map_or(0, |(_, stamp)| stamp.size);
    }
    let named = clearing.all.iter().filter(|goes| goes.is_named);
    clearing.is_unsure = named.clone().any(|goes| goes.kind == Kind::Unsure);
    let mut edited = named.filter_map(|goes| goes.file.as_ref()).collect::<Vec<_>>();
    edited.sort_by_key(|(_, stamp)| std::cmp::Reverse(stamp.changed));
    clearing.edited = edited.into_iter().map(|(name, _)| name.clone()).collect();
    clearing
}

fn overview(found: &[Found], book: &Book) -> Overview {
    let owners = book.owners();
    let mut all = Overview::default();
    for folder in found {
        all.size += folder.files.iter().chain(&folder.parts).map(|(_, stamp)| stamp.size).sum::<u64>();
        for Judged { kind, entry, .. } in judge(folder, book, &owners) {
            all.files += 1;
            all.unknown += usize::from(kind == Kind::Unknown);
            // What is beside a copy belongs to it.
            all.edited += usize::from(kind == Kind::Unsure || kind.stays() && entry.is_some());
        }
    }
    all
}

/// Looks into a folder of the cache. No link is followed, since what it leads to belongs to somebody else.
fn read_folder(root: &Path, name: &str) -> Option<Found> {
    let path = root.join(name);
    let info = fs::symlink_metadata(&path).ok().filter(fs::Metadata::is_dir)?;
    let mut found = Found { name: name.to_owned(), changed: Stamp::new(&info).changed, ..Default::default() };
    for file in fs::read_dir(path).ok()? {
        // If something can't be read, nobody knows what it is.
        let file = file.ok()?;
        match (file.file_name().into_string(), Stamp::read(&file.path())) {
            (Ok(name), _) if !is_id(&found.name) && is_litter(&name) => {}
            // One that still runs is none of the rest.
            (Ok(name), Some(_)) if is_part(&name) && transfer::is_running(&file.path()) => {}
            (Ok(name), Some(stamp)) if is_part(&name) => found.parts.push((name, stamp)),
            (Ok(name), Some(stamp)) => found.files.push((name, stamp)),
            (name, _) => found.others.push(name.unwrap_or_else(|name| lossy(&name))),
        }
    }
    Some(found)
}

fn lossy(name: &OsStr) -> String {
    name.to_string_lossy().into_owned()
}

/// Deletes a file, if it is still the same. Returns whether it is gone.
fn delete(root: &Path, folder: &str, (name, stamp): &(String, Stamp)) -> io::Result<bool> {
    let path = root.join(folder).join(name);
    if !is_folder(&root.join(folder)) || Stamp::read(&path) != Some(*stamp) {
        return Ok(false);
    }
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(true),
    }
}

fn problem(errors: &[io::Error]) -> Option<String> {
    let files = if errors.len() == 1 { "1 file".to_owned() } else { format!("{} files", errors.len()) };
    Some(match errors.first()? {
        error if error.kind() == ErrorKind::PermissionDenied => {
            format!("The app isn't allowed to delete {files}.")
        }
        error => format!("Couldn't delete {files}: {error}."),
    })
}

impl Copies {
    /// Deletes what this rule says. A file that is just being opened, saved or downloaded is left out.
    pub fn clean(&self, rule: Rule, now: u64) {
        self.clean_only(rule, None, now);
    }

    /// What [`Self::clear`] would delete now.
    pub fn clearing(&self, now: u64) -> Clearing {
        let found = self.scan();
        clearing(&found, &self.book(), now)
    }

    /// Deletes what the user was asked about. What changed or came since then stays.
    pub fn clear(&self, asked: &Clearing, with_edited: bool, now: u64) {
        let asked = if with_edited { &asked.all } else { &asked.unedited };
        self.clean_only(Rule::All { with_edited }, Some(asked), now);
    }

    /// The folders of the cache that the app knows. Anything else there isn't from it.
    pub(super) fn scan(&self) -> Vec<Found> {
        let Some(root) = self.folder.as_deref().filter(|it| is_folder(it)) else { return Vec::new() };
        let known = self.book().known_folders();
        let names = fs::read_dir(root).into_iter().flatten().flatten();
        let names = names.filter_map(|it| it.file_name().into_string().ok());
        let names = names.filter(|name| is_id(name) || known.contains(name));
        names.filter_map(|name| read_folder(root, &name)).collect()
    }

    fn clean_only(&self, rule: Rule, asked: Option<&[Goes]>, now: u64) {
        let Some(root) = &self.folder else { return };
        if let Rule::Due(days) = rule {
            self.free_places(days, now);
        }
        let goes = what_goes(&self.scan(), &self.book(), rule, now);
        let is_asked = |goes: &Goes| asked.is_none_or(|asked| asked.iter().any(|it| goes.is_still(it)));
        let mut errors = Vec::new();
        for all in goes.chunk_by(|a, b| a.folder == b.folder) {
            let Some(folder) = all.first().map(|goes| goes.folder.as_str()) else { continue };
            // Nobody else touches a file from where its lock is held, so what counts is what is there then.
            let look = || {
                let found = read_folder(root, folder);
                let goes =
                    found.map(|found| what_goes(&[found], &self.book(), rule, now)).unwrap_or_default();
                goes.into_iter().filter(is_asked).collect::<Vec<_>>()
            };
            let mut remove = |goes: &Goes| match goes.file.as_ref().map(|file| delete(root, folder, file)) {
                Some(Ok(is_gone)) => is_gone,
                Some(Err(error)) => {
                    errors.push(error);
                    false
                }
                None => false,
            };
            if is_id(folder) {
                let Some(_busy) = self.try_begin(folder) else { continue };
                let goes = look();
                let gone = goes.iter().filter(|goes| remove(goes)).count();
                self.forget_copy(folder);
                if gone > 0 || goes.iter().any(|goes| goes.kind == Kind::Empty) {
                    // This does nothing if something is still in it.
                    fs::remove_dir(root.join(folder)).ok();
                }
                continue;
            }
            for goes in all {
                let owner = self.owner(goes);
                let busy = owner.as_ref().map(|id| self.try_begin(id));
                if matches!(busy, Some(None))
                    || self.owner(goes) != owner
                    || !look().iter().any(|it| it.is_still(goes))
                {
                    continue;
                }
                if remove(goes)
                    && let Some(id) = &owner
                {
                    self.forget_copy(id);
                }
            }
            self.remove_folder(folder);
        }
        if let Rule::Due(_) = rule {
            self.forget_old(now);
        }
        self.book().problem = problem(&errors).map(Into::into);
        self.write_down();
    }

    /// The id of the file that this is the copy of.
    fn owner(&self, goes: &Goes) -> Option<String> {
        let (name, _) = goes.file.as_ref()?;
        self.book().owners().get(&(goes.folder.clone(), name.as_str())).map(|id| (*id).to_owned())
    }

    /// Forgets a copy that isn't there any more, and its place with it.
    fn forget_copy(&self, id: &str) {
        let entry = self.book().entries.get(id).cloned();
        if entry.is_none_or(|entry| self.copy_of(id, &entry).is_some()) {
            return;
        }
        if let Some(entry) = self.book().entries.get_mut(id) {
            (entry.copy, entry.is_moved, entry.spot) = (None, false, None);
        }
    }

    /// Removes the folder of a chat if nothing is in it, and nothing is on its way there.
    fn remove_folder(&self, name: &str) {
        let Some(root) = &self.folder else { return };
        // It is held meanwhile, so that no download begins in a folder that goes.
        let mut book = self.book();
        if !book.needs(name) && is_folder(&root.join(name)) && fs::remove_dir(root.join(name)).is_ok() {
            book.folders.remove(name);
        }
    }

    /// After a file was saved, its old place was kept for a program that may still have it open. That ends some time.
    fn free_places(&self, days: u64, now: u64) {
        let is_old = |entry: &Entry| now.saturating_sub(entry.opened_at) >= days * DAY;
        let entries = self.book().entries.clone();
        let moved =
            entries.iter().filter(|(_, entry)| entry.is_moved && entry.spot.is_some() && is_old(entry));
        for (id, _) in moved {
            if let Some(_busy) = self.try_begin(id) {
                self.forget_copy(id);
            }
        }
    }

    /// How much is there, and why the last cleaning didn't work.
    pub fn overview(&self) -> (Overview, Option<SharedString>) {
        let found = self.scan();
        let book = self.book();
        (overview(&found, &book), book.problem.clone())
    }

    /// Cleans a moment after the start, and then once a day.
    pub fn keep_clean(cx: &mut App) {
        cx.spawn(async move |cx| {
            let mut last = None;
            cx.background_executor().timer(START_DELAY).await;
            loop {
                let time = now() as u64;
                if last.is_none_or(|last| time.abs_diff(last) >= DAY) {
                    last = Some(time);
                    let (copies, days) =
                        cx.update(|cx| (Self::of(cx), Preferences::of(cx).keeps_opened.days()));
                    let tidy = move || {
                        copies.gather(time);
                        copies.clean(Rule::Due(days), time);
                    };
                    cx.background_spawn(async move { tidy() }).await;
                    cx.update(Self::changed);
                }
                cx.background_executor().timer(TICK).await;
            }
        })
        .detach();
    }

    /// Hermes has archived or deleted a chat, or deleted a group, and the user wanted it here. The files that nothing
    /// else shows go.
    pub fn chat_left(chat: &ChatKey, cx: &mut App) {
        Self::left(cx, |copies| copies.leave(&chat.machine, &chat.profile, None, &chat.id));
    }

    pub fn group_left(group: &RoomId, cx: &mut App) {
        Self::left(cx, |copies| copies.leave("", &ProfileId::default(), Some(group), group));
    }

    fn left(cx: &mut App, leave: impl FnOnce(&Self)) {
        let copies = Self::of(cx);
        leave(&copies);
        if std::mem::replace(&mut copies.book().is_leaving, true) {
            return;
        }
        cx.spawn(async move |cx| {
            cx.background_executor().timer(LEAVE_DELAY).await;
            copies.book().is_leaving = false;
            cx.background_spawn(async move { copies.clean(Rule::Left, now() as u64) }).await;
            cx.update(Self::changed);
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{
        copies::Source,
        kit::{Kit, SENT, age, edit, file, read},
        transfer::Transfer,
    };

    const ALL: Rule = Rule::All { with_edited: true };
    const UNEDITED: Rule = Rule::All { with_edited: false };

    fn today() -> u64 {
        now() as u64
    }

    fn in_days(days: u64) -> u64 {
        today() + days * DAY
    }

    /// Opens a file in these chats.
    fn open(kit: &Kit, path: &str, chats: &[&'static str]) -> Source {
        let source = file(path);
        for chat in chats {
            kit.copies.note(&source, &(*chat).into(), today());
        }
        kit.open(&source).unwrap();
        source
    }

    /// The names of what goes, without deleting anything.
    fn goes(kit: &Kit, rule: Rule, now: u64) -> Vec<String> {
        let goes = what_goes(&kit.copies.scan(), &kit.copies.book(), rule, now);
        goes.into_iter().filter_map(|goes| Some(goes.file?.0)).collect()
    }

    #[test]
    fn copies_go_by_their_last_use() {
        let kit = Kit::new();
        let (first, second) = (open(&kit, "/a.pdf", &["1"]), open(&kit, "/b.pdf", &["1"]));
        for (rule, days, count) in [(7, 6, 0), (7, 8, 2), (30, 29, 0), (30, 31, 2), (90, 89, 0), (90, 91, 2)]
        {
            assert_eq!(goes(&kit, Rule::Due(rule), in_days(days)).len(), count, "{rule} {days}");
        }
        // To open it once more counts.
        kit.copies.book().entries.get_mut(&first.id()).unwrap().opened_at = in_days(20);
        assert_eq!(goes(&kit, Rule::Due(30), in_days(31)), ["b.pdf"]);
        kit.copies.clean(Rule::Due(30), in_days(31));
        assert!(kit.cached(&first).exists() && !kit.cached(&second).exists());
        kit.open(&second).unwrap();
        assert_eq!(kit.loads.get(), 3);
    }

    /// All of these are in one folder.
    #[test]
    fn a_neighbour_is_never_deleted() {
        let kit = Kit::new();
        let paths = [
            "/due/report.txt",
            "/edited/report.txt",
            "/new/report.txt",
            "/x/shared.txt",
            "/x/left.txt",
            "/x/saved.txt",
        ];
        let [due, edited, new, shared, left, saved] = paths.map(|path| open(&kit, path, &["1"]));
        kit.copies.note(&shared, &"2".into(), today());
        let saved_copy = kit.cached(&saved);
        kit.save(&saved).unwrap();
        edit(&kit.cached(&edited), "mine");
        let folder = kit.cached(&due).parent().unwrap().to_owned();
        let foreign = folder.join("shopping list.txt");
        std::fs::write(&foreign, "mine").unwrap();
        std::fs::create_dir(folder.join("pictures")).unwrap();
        let of = |source: &Source| kit.cached(source);
        let stays = [of(&edited), of(&new), of(&shared), foreign.clone(), folder.join("pictures")];
        let later = in_days(31);
        for source in [&new, &shared, &left] {
            kit.copies.book().entries.get_mut(&source.id()).unwrap().opened_at = later - 5;
        }
        let (due_copy, left_copy) = (of(&due), of(&left));
        assert_eq!(goes(&kit, Rule::Due(30), later), ["report.txt"]);
        kit.copies.clean(Rule::Due(30), later);
        assert!(!due_copy.exists() && left_copy.exists() && stays.iter().all(|path| path.exists()));
        // Its chat goes, and only what is in no other one.
        kit.copies.leave("home", &"work".into(), None, "1");
        kit.copies.clean(Rule::Left, later + RECENT);
        assert!(!left_copy.exists() && stays[2].exists());
        assert!(stays[0].exists() && foreign.exists() && !stays[1].exists());
        kit.copies.clear(&kit.copies.clearing(later + DAY), false, later + DAY);
        assert!(stays[0].exists() && foreign.exists() && !stays[2].exists());
        // Only the user takes the rest, and what is no file stays in any case.
        let asked = kit.copies.clearing(later + DAY);
        assert_eq!((asked.files, asked.edited.len()), (0, 2));
        kit.copies.clear(&asked, true, later + DAY);
        assert!(!stays[0].exists() && !foreign.exists() && stays[4].exists());
        assert!(!saved_copy.exists() && kit.copies.saved(&saved.id()).is_some());
    }

    #[test]
    fn what_a_program_made_of_a_copy_keeps_both() {
        for name in ["a.jpg~", ".a.jpg.swp", "a.png", "a_files/x.css"] {
            let kit = Kit::new();
            let (copy, other) =
                (kit.cached(&open(&kit, "/a.jpg", &["1"])), kit.cached(&open(&kit, "/b.jpg", &["1"])));
            let beside = copy.with_file_name(name);
            std::fs::create_dir_all(beside.parent().unwrap()).unwrap();
            std::fs::write(&beside, "mine").unwrap();
            kit.copies.leave("home", &"work".into(), None, "1");
            kit.copies.clean(Rule::Due(7), in_days(400));
            kit.copies.clean(UNEDITED, in_days(400));
            assert!(copy.exists() && beside.exists() && !other.exists(), "{name}");
        }
    }

    #[test]
    fn what_a_file_manager_leaves_is_no_work_of_the_user() {
        let kit = Kit::new();
        let copy = kit.cached(&open(&kit, "/a.jpg", &["1"]));
        let litter = copy.with_file_name(".directory");
        std::fs::write(&litter, "").unwrap();
        assert_eq!((kit.copies.overview().0.files, kit.copies.overview().0.edited), (1, 0));
        kit.copies.clean(ALL, in_days(1));
        assert!(!copy.exists() && litter.exists());
    }

    /// The user finds it in the settings, also if the app has forgotten all else of the chat.
    #[test]
    fn what_is_left_in_the_folder_of_a_chat_is_still_counted() {
        let mut kit = Kit::new();
        let copy = kit.cached(&open(&kit, "/dark.jpg", &["1"]));
        let export = copy.with_file_name("holiday.png");
        std::fs::write(&export, "mine").unwrap();
        kit.copies.leave("home", &"work".into(), None, "1");
        kit.copies.clean(Rule::Due(30), in_days(1));
        kit.restart();
        assert!(!copy.exists() && kit.copies.book().entries.is_empty());
        let asked = kit.copies.clearing(in_days(1));
        assert_eq!((asked.files, asked.edited.as_slice()), (0, &["holiday.png".to_owned()][..]));
        kit.copies.clear(&asked, true, in_days(1));
        assert!(!export.parent().unwrap().exists());
    }

    #[test]
    fn a_file_that_came_beside_a_copy_after_the_question_keeps_it() {
        let kit = Kit::new();
        let (a, b) = (kit.cached(&open(&kit, "/a.jpg", &["1"])), kit.cached(&open(&kit, "/b.jpg", &["1"])));
        let asked = kit.copies.clearing(in_days(1));
        std::fs::write(a.with_file_name("a.png"), "mine").unwrap();
        kit.copies.clear(&asked, true, in_days(1));
        assert!(a.exists() && a.with_file_name("a.png").exists() && !b.exists());
    }

    #[test]
    fn a_download_keeps_its_folder() {
        let kit = Kit::new();
        let copy = kit.cached(&open(&kit, "/a.jpg", &["1"]));
        let load = |part: &Path| {
            // It waits so long for Hermes that its part looks old, and all else of the folder goes.
            age(part, 1);
            kit.copies.clean(ALL, in_days(1));
            assert!(!copy.exists() && part.exists());
            Ok(std::fs::write(part, SENT)?)
        };
        let new = kit.copies.open(&file("/x/a.jpg"), "1", &Transfer::new(), load).unwrap();
        assert_eq!(read(&new), SENT);
    }

    #[test]
    fn copies_go_with_their_last_chat() {
        let kit = Kit::new();
        let shared = open(&kit, "/shared.pdf", &["1", "2"]);
        let own = open(&kit, "/own.pdf", &["1"]);
        let other = Source::in_chat(&"home".into(), &"other profile".into(), "/own.pdf");
        kit.copies.note(&other, &"1".into(), today());
        kit.open(&other).unwrap();
        let later = today() + RECENT + 1;
        kit.copies.leave("home", &"work".into(), None, "1");
        assert_eq!(goes(&kit, Rule::Left, today()), [""; 0], "it was opened just now");
        kit.copies.clean(Rule::Left, later);
        assert!(!kit.cached(&own).exists());
        assert!(kit.cached(&shared).exists() && kit.cached(&other).exists());
        kit.copies.leave("home", &"work".into(), None, "2");
        // What had to stay for a moment goes with the cleaning of the day.
        kit.copies.clean(Rule::Due(30), later);
        assert!(!kit.cached(&shared).exists() && kit.cached(&other).exists());
    }

    #[test]
    fn another_chat_protects_a_copy_also_if_it_only_showed_the_file() {
        let mut kit = Kit::new();
        kit.copies.note(&file("/a.pdf"), &"earlier".into(), today());
        kit.restart();
        open(&kit, "/a.pdf", &["1"]);
        kit.copies.leave("home", &"work".into(), None, "1");
        assert!(goes(&kit, Rule::Left, today() + DAY).is_empty());
        kit.copies.leave("home", &"work".into(), None, "earlier");
        assert_eq!(goes(&kit, Rule::Left, today() + DAY), ["a.pdf"]);
    }

    #[test]
    fn the_copies_of_a_group_go_with_it() {
        let kit = Kit::new();
        let source = Source::in_group(&"room".into(), "file-1", "notes.txt");
        kit.copies.note(&source, &"room".into(), today());
        kit.open(&source).unwrap();
        kit.copies.leave("", &"".into(), None, "room");
        kit.copies.leave("", &"".into(), Some(&"other".into()), "other");
        assert!(goes(&kit, Rule::Left, today() + DAY).is_empty());
        kit.copies.leave("", &"".into(), Some(&"room".into()), "room");
        assert_eq!(goes(&kit, Rule::Left, today() + DAY), ["notes.txt"]);
    }

    #[test]
    fn edited_copies_only_go_if_the_user_says_so() {
        let kit = Kit::new();
        let (same, edited) = (open(&kit, "/a.txt", &["1"]), open(&kit, "/b.txt", &["1"]));
        // It has as many letters as before.
        edit(&kit.cached(&edited), &SENT.to_uppercase());
        // A program put something beside this one.
        let beside = open(&kit, "/c.txt", &["1"]);
        std::fs::write(kit.cached(&beside).with_file_name("c.csv"), "mine").unwrap();
        kit.copies.leave("home", &"work".into(), None, "1");
        let all = kit.copies.overview().0;
        assert_eq!((all.files, all.edited, all.unknown), (4, 2, 0));
        kit.copies.clean(Rule::Left, in_days(1));
        kit.copies.clean(Rule::Due(7), in_days(400));
        kit.copies.clean(UNEDITED, in_days(400));
        assert!(!kit.cached(&same).exists());
        assert!(kit.cached(&edited).exists() && kit.cached(&beside).exists());
        kit.copies.clean(ALL, in_days(400));
        assert_eq!(kit.copies.overview().0, Overview::default());
    }

    #[test]
    fn the_question_counts_what_goes() {
        let kit = Kit::new();
        assert_eq!(kit.copies.clearing(today()), Clearing::default());
        for path in ["/a.txt", "/b.txt"] {
            open(&kit, path, &["1"]);
        }
        let saved = kit.save(&open(&kit, "/saved.txt", &["1"])).unwrap();
        let edited = open(&kit, "/edited.txt", &["1"]);
        edit(&kit.cached(&edited), "mine");
        let beside = open(&kit, "/c.txt", &["1"]);
        let export = kit.cached(&beside).with_file_name("c.csv");
        std::fs::write(&export, "mine").unwrap();
        age(&export, 1);
        kit.put("00000000000000aa/old.txt", 3);
        assert_eq!(kit.copies.clearing(today()).files, 1, "the others were opened just now");
        let later = in_days(1);
        let asked = kit.copies.clearing(later);
        assert_eq!((asked.files, asked.unknown), (3, 1));
        assert_eq!(asked.size as usize, 2 * SENT.len() + "old".len());
        assert_eq!(asked.edited, ["edited.txt", "c.csv"], "what was changed, and not what is beside it");
        kit.copies.clear(&asked, false, later);
        let left = kit.copies.clearing(later);
        assert_eq!((left.files, left.size, left.edited.len()), (0, 0, 2));
        kit.copies.clear(&left, true, later);
        assert_eq!(kit.copies.overview().0, Overview::default());
        assert!(saved.exists());
    }

    #[test]
    fn what_the_question_did_not_count_stays() {
        let kit = Kit::new();
        let (same, edited) = (open(&kit, "/a.txt", &["1"]), open(&kit, "/b.txt", &["1"]));
        let asked = kit.copies.clearing(in_days(1));
        // Both happen while the question is there.
        edit(&kit.cached(&edited), "mine");
        let new = open(&kit, "/c.txt", &["1"]);
        kit.copies.clear(&asked, true, in_days(2));
        assert!(!kit.cached(&same).exists());
        assert!(kit.cached(&edited).exists() && kit.cached(&new).exists());
    }

    /// Their folders had the id that Hermes gave the file, in any form. So nobody can tell them from something else.
    #[test]
    fn earlier_copies_of_groups_stay() {
        let kit = Kit::new();
        let ids = ["file-1", "att_0123456789abcdef", "0123456789abcdef0123456789abcdef"];
        let ids = ids.into_iter().chain(["5f0c1a52-7d3e-4b7a-9c55-0a1b2c3d4e5f"]);
        let copies = ids.map(|id| kit.put(&format!("{id}/notes.txt"), 400)).collect::<Vec<_>>();
        assert_eq!(kit.copies.clearing(today()), Clearing::default());
        for rule in [Rule::Left, Rule::Due(7), ALL] {
            kit.copies.clean(rule, today());
        }
        assert!(copies.iter().all(|path| path.exists()));
    }

    #[test]
    fn what_came_back_after_saving_counts_as_edited() {
        let kit = Kit::new();
        let source = open(&kit, "/a.txt", &["1"]);
        let saved = kit.save(&source).unwrap();
        std::fs::write(kit.cached(&source), "mine").unwrap();
        kit.copies.leave("home", &"work".into(), None, "1");
        kit.copies.clean(Rule::Due(7), in_days(400));
        kit.copies.clean(UNEDITED, in_days(400));
        assert_eq!(read(&kit.cached(&source)), "mine");
        kit.copies.clean(ALL, in_days(400));
        assert!(!kit.cached(&source).exists() && saved.exists());
    }

    #[test]
    fn the_empty_folder_of_a_saved_file_waits_for_its_age() {
        let kit = Kit::new();
        let source = open(&kit, "/a.txt", &["1"]);
        kit.save(&source).unwrap();
        let folder = kit.cached(&source).parent().unwrap().to_owned();
        kit.copies.clean(ALL, in_days(1));
        kit.copies.clean(Rule::Due(30), in_days(29));
        assert!(folder.exists());
        // Then the name is free for others too.
        kit.copies.clean(Rule::Due(30), in_days(31));
        assert!(!folder.exists() && kit.copies.book().entries[&source.id()].spot.is_none());
        assert!(kit.copies.saved(&source.id()).is_some());
    }

    #[test]
    fn old_copies_go_by_their_times() {
        let kit = Kit::new();
        let old = kit.put("00000000000000aa/a.pdf", 40);
        let edited = kit.put("00000000000000ab/a.pdf", 40);
        age(&edited, 3);
        let moved = kit.put("00000000000000ac/a.pdf", 40);
        age(moved.parent().unwrap(), 3);
        let all = kit.copies.overview().0;
        assert_eq!((all.files, all.edited, all.unknown), (3, 0, 3));
        assert!(goes(&kit, Rule::Left, today()).is_empty(), "nobody knows their chats");
        kit.copies.clean(Rule::Due(30), today());
        assert!(!old.exists() && edited.exists() && moved.exists());
        kit.copies.clean(UNEDITED, today());
        assert!(!edited.exists() && !moved.exists());
    }

    #[test]
    fn a_lost_record_deletes_nothing_that_is_new() {
        let mut kit = Kit::new();
        let copy = kit.cached(&open(&kit, "/a.txt", &["1"]));
        edit(&copy, "mine");
        kit.copies.write_down();
        kit.restart();
        // Without any trace of the record, nobody knows that something was lost.
        for lost in ["{", "[]"] {
            std::fs::write(kit.root.join("state/files.json"), lost).unwrap();
            std::fs::remove_file(kit.root.join("state/files-unread.json")).ok();
            kit.restart();
            kit.copies.clean(Rule::Left, in_days(1));
            kit.copies.clean(Rule::Due(7), in_days(400));
            kit.copies.clean(UNEDITED, in_days(400));
            assert_eq!(read(&copy), "mine");
            // The user still finds it in the settings.
            let asked = kit.copies.clearing(in_days(400));
            assert_eq!((asked.is_unsure, asked.edited), (true, vec!["a.txt".to_owned()]));
        }
    }

    #[test]
    fn a_damaged_record_deletes_no_more_than_a_whole_one() {
        for is_all_lost in [true, false] {
            let mut kit = Kit::new();
            let (edited, same) = (open(&kit, "/edited.txt", &["1"]), open(&kit, "/same.txt", &["1"]));
            let [edited_copy, same_copy] = [&edited, &same].map(|it| kit.cached(it));
            edit(&edited_copy, "mine");
            kit.restart();
            let record = kit.root.join("state/files.json");
            let whole = read(&record);
            let mut all: Vec<serde_json::Value> = serde_json::from_str(&whole).unwrap();
            // What this version needs has another form.
            let lost = all.iter_mut().find(|it| it["name"] == "edited.txt").unwrap();
            lost["chats"] = "1".into();
            let damaged = serde_json::to_string(&all).unwrap();
            let damaged = if is_all_lost { whole[..whole.len() - 9].to_owned() } else { damaged };
            std::fs::write(&record, &damaged).unwrap();
            // It stays so after more starts, and when the file is used again.
            for _ in 0..2 {
                kit.restart();
                kit.copies.note(&edited, &"1".into(), today());
                kit.copies.write_down();
            }
            assert_eq!(read(&kit.root.join("state/files-unread.json")), damaged);
            kit.copies.leave("home", &"work".into(), None, "1");
            kit.copies.clean(Rule::Left, in_days(1));
            let asked = kit.copies.clearing(in_days(400));
            assert!(asked.is_unsure && asked.edited.contains(&"edited.txt".to_owned()), "{asked:?}");
            kit.copies.clear(&asked, false, in_days(400));
            kit.copies.clean(Rule::Due(7), in_days(400));
            assert_eq!(read(&edited_copy), "mine");
            // What is still known goes as before.
            assert_eq!(same_copy.exists(), is_all_lost);
            kit.copies.clear(&asked, true, in_days(400));
            assert!(!edited_copy.exists());
        }
    }

    #[test]
    fn everything_else_in_the_folder_stays() {
        let kit = Kit::new();
        let others = ["readme.txt", "ABCDEF0123456789/a", "00000000000000a/a", "room-file-1/a"];
        let others = others.map(|path| match path.contains('/') {
            true => kit.put(path, 400),
            false => {
                let place = kit.put("x/a", 400).parent().unwrap().with_file_name(path);
                std::fs::write(&place, "").unwrap();
                place
            }
        });
        let deep = kit.put("00000000000000aa/folder/a", 400);
        let beside = kit.put("00000000000000aa/b", 400);
        kit.copies.clean(ALL, today());
        assert!(others.iter().all(|path| path.exists()));
        assert!(deep.exists() && !beside.exists(), "only files go, and a folder that isn't empty stays");
    }

    #[cfg(unix)]
    #[test]
    fn follows_no_link() {
        use std::os::unix::fs::symlink;
        let kit = Kit::new();
        let precious = kit.root.join("precious");
        std::fs::create_dir(&precious).unwrap();
        std::fs::write(precious.join("a"), "").unwrap();
        age(&precious.join("a"), 400);
        kit.put("00000000000000aa/b", 400);
        let cache = kit.root.join("cache");
        symlink(&precious, cache.join("00000000000000ab")).unwrap();
        symlink(precious.join("a"), cache.join("00000000000000aa/a")).unwrap();
        symlink(&precious, cache.join("00000000000000aa/c")).unwrap();
        kit.copies.clean(ALL, in_days(1));
        assert!(precious.join("a").exists());
        assert!(cache.join("00000000000000ab").exists() && cache.join("00000000000000aa/a").exists());
        assert!(!cache.join("00000000000000aa/b").exists());
        // The folder itself can be one.
        let real = kit.put("00000000000000ac/a", 400);
        let elsewhere = kit.root.join("elsewhere");
        std::fs::rename(&cache, &elsewhere).unwrap();
        symlink(&elsewhere, &cache).unwrap();
        kit.copies.clean(ALL, in_days(1));
        assert!(real.exists());
        assert_eq!(kit.copies.overview().0, Overview::default());
    }

    #[test]
    fn parts_of_downloads_go_unless_they_are_new() {
        let kit = Kit::new();
        let source = open(&kit, "/a.txt", &["1"]);
        let folder = kit.cached(&source).parent().unwrap().to_owned();
        let old = folder.join(".hermes-1.part");
        std::fs::write(&old, "half").unwrap();
        age(&old, 1);
        std::fs::write(folder.join(".hermes-2.part"), "half").unwrap();
        kit.copies.clean(Rule::Left, today());
        assert!(!old.exists() && folder.join(".hermes-2.part").exists() && kit.cached(&source).exists());
    }

    #[test]
    fn a_running_download_and_a_new_copy_stay() {
        let kit = Kit::new();
        let source = file("/a.txt");
        let load = |part: &Path| {
            kit.load(part)?;
            kit.copies.clean(ALL, in_days(400));
            assert!(part.exists());
            Ok(())
        };
        kit.copies.open(&source, "chat", &Transfer::new(), load).unwrap();
        for rule in [Rule::Left, Rule::Due(7), ALL] {
            kit.copies.clean(rule, today() + RECENT / 2);
        }
        assert!(kit.cached(&source).exists());
        kit.copies.clean(ALL, today() + RECENT + 1);
        assert!(!kit.cached(&source).exists());
    }

    #[test]
    fn saving_and_deleting_at_once_loses_nothing() {
        for round in 0..40 {
            let kit = Kit::new();
            let source = open(&kit, "/a.txt", &["1"]);
            let (copies, later) = (&kit.copies, in_days(400));
            let saved = std::thread::scope(|scope| {
                scope.spawn(move || copies.clean(ALL, later));
                if round % 2 == 0 {
                    std::thread::yield_now();
                }
                copies.save(&source, &Transfer::new(), |part| Ok(std::fs::write(part, SENT)?)).unwrap()
            });
            assert_eq!(read(&saved), SENT);
        }
    }

    #[cfg(unix)]
    #[test]
    fn says_what_could_not_be_deleted() {
        use std::os::unix::fs::PermissionsExt;
        let kit = Kit::new();
        let source = open(&kit, "/a.txt", &["1"]);
        let folder = kit.cached(&source).parent().unwrap().to_owned();
        let allow = |mode| std::fs::set_permissions(&folder, PermissionsExt::from_mode(mode)).unwrap();
        allow(0o500);
        kit.copies.clean(ALL, in_days(1));
        let problem = kit.copies.overview().1;
        let is_root = !kit.cached(&source).exists();
        allow(0o700);
        assert!(is_root || problem.unwrap() == "The app isn't allowed to delete 1 file.");
        kit.copies.clean(ALL, in_days(1));
        assert_eq!(kit.copies.overview(), (Overview::default(), None));
    }

    #[test]
    fn forgets_what_is_nowhere() {
        let kit = Kit::new();
        let (seen, left) = (file("/seen.txt"), open(&kit, "/left.txt", &["1"]));
        kit.copies.note(&seen, &"2".into(), today());
        kit.copies.leave("home", &"work".into(), None, "1");
        let known = |kit: &Kit| {
            let book = kit.copies.book();
            [&seen, &left].map(|it| book.entries.contains_key(&it.id()))
        };
        kit.copies.clean(Rule::Due(30), in_days(1));
        assert_eq!(known(&kit), [true, false]);
        kit.copies.clean(Rule::Due(30), in_days(91));
        assert_eq!(known(&kit), [false, false]);
    }
}
