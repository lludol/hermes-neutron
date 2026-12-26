//! Deletes copies of files that the user opened: after some time, with their last chat, and when he says so. All of it
//! goes through [`what_goes`], and nothing outside of the folder of the copies is ever deleted.
//!
//! A copy that was changed since its download is the work of the user. Only he deletes it, with “Clear now”.

use super::copies::{Book, Copies, Entry, Stamp, is_part};
use crate::{
    ago::now,
    chat::ChatKey,
    ids::{ProfileId, RoomId},
    preferences::Preferences,
};
use gpui::{App, AppContext, SharedString};
use std::{
    collections::HashMap,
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

/// A folder of the cache, which has one copy.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Found {
    /// The name of the folder, 16 hexadecimal digits.
    id: String,
    /// When something in it got or lost its name, in nanoseconds.
    changed: u64,
    files: Vec<(String, Stamp)>,
    /// Downloads that ended with the app.
    parts: Vec<(String, Stamp)>,
    /// There is something else, such as a link or a folder.
    has_more: bool,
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

#[derive(Debug, PartialEq)]
enum Kind {
    /// It is as Hermes sent it.
    Same,
    Edited,
    /// The app has no record of it.
    Unknown,
}

/// What of a folder goes. The folder itself goes too if nothing is left in it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Goes {
    id: String,
    files: Vec<(String, Stamp)>,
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

/// Whether a file of a folder is as Hermes sent it. What a program put beside the copy is none of the app.
fn is_same((name, stamp): &(String, Stamp), entry: &Entry) -> bool {
    *name == entry.name() && entry.copy == Some(*stamp)
}

fn kind(found: &Found, book: &Book) -> Kind {
    let entry = book.entries.get(&found.id);
    let Some(entry) = entry.filter(|it| it.copy.is_some() || it.is_moved) else {
        // The lost part of the record may have said that it was edited, so only the user decides.
        return if book.is_incomplete { Kind::Edited } else { Kind::Unknown };
    };
    if found.has_more || !found.files.iter().all(|file| is_same(file, entry)) {
        Kind::Edited
    } else {
        Kind::Same
    }
}

/// Decides what is deleted, and is the only place that does. `book` has the record.
pub(super) fn what_goes(found: &[Found], book: &Book, rule: Rule, now: u64) -> Vec<Goes> {
    let goes = found.iter().filter_map(|folder| {
        let entry = book.entries.get(&folder.id);
        let opened_at = entry.map_or(0, |entry| entry.opened_at);
        let times = folder.files.iter().map(|(_, stamp)| stamp.changed).chain([folder.changed]);
        let touched_at = times.max().unwrap_or(0) / 1_000_000_000;
        // A time after now is one of a wrong clock.
        let is_recent = |time: u64| now.abs_diff(time) < RECENT;
        let is_old = |time: u64, days: u64| now.saturating_sub(time) >= days * DAY;
        let kind = kind(folder, book);
        let is_left = kind == Kind::Same && entry.is_some_and(|entry| entry.chats.is_empty());
        let is_due = |days| match kind {
            Kind::Edited => false,
            Kind::Same if opened_at > 0 && !folder.files.is_empty() => is_old(opened_at, days),
            Kind::Same | Kind::Unknown => is_old(opened_at.max(touched_at), days),
        };
        let is_chosen = match rule {
            Rule::Due(days) => is_left && !folder.files.is_empty() || is_due(days),
            // A program may still save a moved file where it was, so an empty folder only goes by its age.
            _ if folder.files.is_empty() => false,
            Rule::Left => is_left,
            Rule::All { with_edited } => with_edited || kind != Kind::Edited,
        };
        let is_chosen = is_chosen && !is_recent(opened_at.max(touched_at));
        let parts = folder.parts.iter().filter(|(_, stamp)| !is_recent(stamp.changed / 1_000_000_000));
        let files = folder.files.iter().filter(|_| is_chosen);
        let files = files.chain(parts).cloned().collect::<Vec<_>>();
        (is_chosen || !files.is_empty()).then(|| Goes { id: folder.id.clone(), files })
    });
    goes.collect()
}

fn clearing(found: &[Found], book: &Book, now: u64) -> Clearing {
    let goes = |with_edited| what_goes(found, book, Rule::All { with_edited }, now);
    let mut clearing = Clearing { unedited: goes(false), all: goes(true), ..Default::default() };
    let folders = found.iter().map(|folder| (folder.id.as_str(), folder)).collect::<HashMap<_, _>>();
    let kind_of = |goes: &Goes| kind(folders[goes.id.as_str()], book);
    for goes in &clearing.unedited {
        let files = goes.files.iter().filter(|(name, _)| !is_part(name)).count();
        clearing.files += files;
        clearing.size += goes.files.iter().map(|(_, stamp)| stamp.size).sum::<u64>();
        clearing.unknown += if kind_of(goes) == Kind::Unknown { files } else { 0 };
    }
    let mut edited = Vec::new();
    for goes in clearing.all.iter().filter(|goes| kind_of(goes) == Kind::Edited) {
        let files = goes.files.iter().filter(|(name, _)| !is_part(name)).collect::<Vec<_>>();
        let entry = book.entries.get(&goes.id);
        clearing.is_unsure |= entry.is_none_or(|it| it.copy.is_none() && !it.is_moved);
        let is_changed = |file: &(String, Stamp)| entry.is_none_or(|it| !is_same(file, it));
        // If only something else is beside the copy, the copy stands for it.
        let has_changed = files.iter().any(|file| is_changed(file));
        edited.extend(files.into_iter().filter(|file| !has_changed || is_changed(file)));
    }
    edited.sort_by_key(|(_, stamp)| std::cmp::Reverse(stamp.changed));
    clearing.edited = edited.into_iter().map(|(name, _)| name.clone()).collect();
    clearing
}

fn overview(found: &[Found], book: &Book) -> Overview {
    let mut all = Overview::default();
    for folder in found {
        let kind = kind(folder, book);
        all.size += folder.files.iter().chain(&folder.parts).map(|(_, stamp)| stamp.size).sum::<u64>();
        all.files += folder.files.len();
        match kind {
            // What is beside an edited file belongs to it.
            Kind::Edited => all.edited += usize::from(!folder.files.is_empty()),
            Kind::Unknown => all.unknown += folder.files.len(),
            Kind::Same => {}
        }
    }
    all
}

fn is_id(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|it| matches!(it, b'0'..=b'9' | b'a'..=b'f'))
}

/// Looks into a folder of the cache. No link is followed, since what it leads to belongs to somebody else.
fn read_folder(folder: &Path, id: &str) -> Option<Found> {
    let path = folder.join(id);
    let info = fs::symlink_metadata(&path).ok().filter(|info| is_id(id) && info.is_dir())?;
    let mut found = Found { id: id.to_owned(), changed: Stamp::new(&info).changed, ..Default::default() };
    for file in fs::read_dir(path).ok()? {
        // If something can't be read, nobody knows what it is.
        let file = file.ok()?;
        match (file.file_name().into_string(), Stamp::read(&file.path())) {
            (Ok(name), Some(stamp)) if is_part(&name) => found.parts.push((name, stamp)),
            (Ok(name), Some(stamp)) => found.files.push((name, stamp)),
            _ => found.has_more = true,
        }
    }
    Some(found)
}

fn scan(folder: &Path) -> Vec<Found> {
    if !fs::symlink_metadata(folder).is_ok_and(|info| info.is_dir()) {
        return Vec::new();
    }
    let names = fs::read_dir(folder).into_iter().flatten().flatten();
    let names = names.filter_map(|it| it.file_name().into_string().ok());
    names.filter_map(|name| read_folder(folder, &name)).collect()
}

/// Deletes these files, if they are still the same. Returns those that are gone, and why others aren't.
fn delete(folder: &Path, goes: &Goes) -> (Vec<String>, Vec<io::Error>) {
    let (mut gone, mut errors) = (Vec::new(), Vec::new());
    let folder = folder.join(&goes.id);
    for (name, stamp) in &goes.files {
        let path = folder.join(name);
        if Stamp::read(&path) != Some(*stamp) {
            continue;
        }
        match fs::remove_file(path) {
            Ok(()) => gone.push(name.clone()),
            Err(error) if error.kind() == ErrorKind::NotFound => gone.push(name.clone()),
            Err(error) => errors.push(error),
        }
    }
    // This does nothing if something is still in it.
    fs::remove_dir(folder).ok();
    (gone, errors)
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
        let found = self.folder.as_deref().map(scan).unwrap_or_default();
        clearing(&found, &self.book(), now)
    }

    /// Deletes what the user was asked about. What changed or came since then stays.
    pub fn clear(&self, asked: &Clearing, with_edited: bool, now: u64) {
        let asked = if with_edited { &asked.all } else { &asked.unedited };
        self.clean_only(Rule::All { with_edited }, Some(asked), now);
    }

    fn clean_only(&self, rule: Rule, asked: Option<&[Goes]>, now: u64) {
        let Some(folder) = &self.folder else { return };
        let found = scan(folder);
        let goes = what_goes(&found, &self.book(), rule, now);
        let mut errors = Vec::new();
        for id in goes.into_iter().map(|goes| goes.id) {
            let Some(_busy) = self.try_begin(&id) else { continue };
            // Nobody else touches it from here on, so what counts is what is there now.
            let Some(found) = read_folder(folder, &id) else { continue };
            let goes = what_goes(&[found], &self.book(), rule, now);
            let Some(goes) = goes.first() else { continue };
            if asked.is_some_and(|asked| !asked.contains(goes)) {
                continue;
            }
            let (gone, failed) = delete(folder, goes);
            errors.extend(failed);
            if let Some(entry) = self.book().entries.get_mut(&id).filter(|it| gone.contains(&it.name())) {
                (entry.copy, entry.is_moved) = (None, false);
            }
        }
        if let Rule::Due(_) = rule {
            self.forget_old(now);
        }
        self.book().problem = problem(&errors).map(Into::into);
        self.write_down();
    }

    /// How much is there, and why the last cleaning didn't work.
    pub fn overview(&self) -> (Overview, Option<SharedString>) {
        let found = self.folder.as_deref().map(scan).unwrap_or_default();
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
                    cx.background_spawn(async move { copies.clean(Rule::Due(days), time) }).await;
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

    /// The ids of what goes, without deleting anything.
    fn goes(kit: &Kit, rule: Rule, now: u64) -> Vec<String> {
        let goes = what_goes(&scan(&kit.root.join("cache")), &kit.copies.book(), rule, now);
        goes.into_iter().map(|goes| goes.id).collect()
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
        assert_eq!(goes(&kit, Rule::Due(30), in_days(31)), [second.id()]);
        kit.copies.clean(Rule::Due(30), in_days(31));
        assert!(kit.cached(&first).exists() && !kit.cached(&second).exists());
        assert!(!kit.cached(&second).parent().unwrap().exists());
        kit.open(&second).unwrap();
        assert_eq!(kit.loads.get(), 3);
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
        let source = file("/a.pdf");
        kit.copies.note(&source, &"earlier".into(), today());
        kit.restart();
        open(&kit, "/a.pdf", &["1"]);
        kit.copies.leave("home", &"work".into(), None, "1");
        assert!(goes(&kit, Rule::Left, today() + DAY).is_empty());
        kit.copies.leave("home", &"work".into(), None, "earlier");
        assert_eq!(goes(&kit, Rule::Left, today() + DAY), [source.id()]);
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
        assert_eq!(goes(&kit, Rule::Left, today() + DAY), [source.id()]);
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
        // Both happens while the question is there.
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
        kit.copies.clean(Rule::Due(30), in_days(31));
        assert!(!folder.exists());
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
        let source = open(&kit, "/a.txt", &["1"]);
        edit(&kit.cached(&source), "mine");
        kit.copies.write_down();
        kit.restart();
        std::fs::write(kit.root.join("state/files.json"), "{").unwrap();
        kit.restart();
        kit.copies.clean(Rule::Left, in_days(1));
        kit.copies.clean(Rule::Due(30), in_days(29));
        assert_eq!(read(&kit.cached(&source)), "mine");
    }

    #[test]
    fn a_damaged_record_deletes_no_more_than_a_whole_one() {
        for is_all_lost in [true, false] {
            let mut kit = Kit::new();
            let (edited, same) = (open(&kit, "/edited.txt", &["1"]), open(&kit, "/same.txt", &["1"]));
            edit(&kit.cached(&edited), "mine");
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
            assert_eq!(read(&kit.cached(&edited)), "mine");
            // What is still known goes as before.
            assert_eq!(kit.cached(&same).exists(), is_all_lost);
            kit.copies.clear(&asked, true, in_days(400));
            assert!(!kit.cached(&edited).exists());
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
        kit.copies.open(&source, &Transfer::new(), load).unwrap();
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
