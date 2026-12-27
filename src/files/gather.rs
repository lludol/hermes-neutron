//! Moves the copies of earlier versions, which had a folder for each file, into the folders of their chats.
//!
//! What the record doesn't know stays where it is, and so does what can't be moved or has something else beside it. The
//! rules for its age are the same there. The new place is in the record before the file moves, and as long as the file
//! is at the old one, that counts. So a move that ends early loses nothing, and goes on at the next start.

use super::{
    copies::{Busy, Copies, Entry, Stamp, is_folder, is_part, move_to_free},
    place::{Spot, chat_folder, is_id, is_numbered},
};
use futures::executor::block_on;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

const DAY: u64 = 24 * 60 * 60;

/// A program that was started just now may not have read its file yet, in seconds.
const RECENT: u64 = 10 * 60;

/// A copy that is about to move. Nobody else touches it until then.
struct Move<'a> {
    id: String,
    before: Entry,
    from: PathBuf,
    to: PathBuf,
    _busy: Busy<'a>,
}

impl Copies {
    pub(super) fn gather(&self, now: u64) {
        let Some(root) = self.folder.as_deref().filter(|it| is_folder(it)) else { return };
        self.find_again();
        let names = fs::read_dir(root).into_iter().flatten().flatten();
        let names = names.filter_map(|it| it.file_name().into_string().ok()).filter(|name| is_id(name));
        let mut ids = names.collect::<Vec<_>>();
        {
            // The first one that the user opened gets the name without a number.
            let book = self.book();
            ids.sort_by_cached_key(|id| (book.entries.get(id).map(|entry| entry.opened_at), id.clone()));
        }
        let moves = ids.into_iter().filter_map(|id| self.plan(root, id, now)).collect::<Vec<_>>();
        if moves.is_empty() {
            return;
        }
        // Once for all of them, since this waits for the disk.
        let is_noted = block_on(self.save_record()).is_ok();
        for it in moves {
            let is_moved = is_noted && move_to_free(&it.from, &it.to).is_ok();
            if !is_moved && let Some(entry) = self.book().entries.get_mut(&it.id) {
                entry.spot = it.before.spot;
            }
            // A program that has had it open since yesterday may still save it there.
            if is_moved && now.saturating_sub(it.before.opened_at) >= DAY {
                fs::remove_dir(root.join(&it.id)).ok();
            }
        }
        self.write_down();
    }

    /// Finds the new place of a copy, if it can move.
    fn plan(&self, root: &Path, id: String, now: u64) -> Option<Move<'_>> {
        let busy = self.try_begin(&id)?;
        let before = self.book().entries.get(&id).cloned().filter(Entry::has_copy)?;
        let from = only_file(&root.join(&id), &before.name())?;
        let changed_at = Stamp::read(&from)?.changed / 1_000_000_000;
        if [before.opened_at, changed_at].iter().any(|time| now.abs_diff(*time) < RECENT) {
            return None;
        }
        let source = &before.source;
        let chat = before.spot.as_ref().map(|spot| &spot.chat).or(before.chats.first())?.clone();
        if let Some((folder, name)) = before.place() {
            // The last move ended between its two steps, so this is one file with two names.
            if is_same_file(&from, &root.join(folder).join(name)) {
                fs::remove_file(&from).ok();
                fs::remove_dir(root.join(&id)).ok();
                return None;
            }
        }
        let place = self.free_place(source, &chat, &mut HashSet::new());
        let to = place.and_then(|(to, _)| Ok((to, self.fill(source, &chat)?)));
        match to {
            Ok((to, _filling)) => Some(Move { id, before, from, to, _busy: busy }),
            Err(_) => {
                if let Some(entry) = self.book().entries.get_mut(&id) {
                    entry.spot = before.spot;
                }
                None
            }
        }
    }

    /// An earlier version that the user went back to writes the record without the places. A file that is exactly as it
    /// was downloaded, with its name and in the folder of its chat, is found again.
    fn find_again(&self) {
        let lost = |entry: &Entry| entry.copy.is_some() && entry.spot.is_none();
        let entries = self.book().entries.clone();
        let entries =
            entries.into_iter().filter(|(id, entry)| lost(entry) && self.copy_of(id, entry).is_none());
        let entries = entries.collect::<Vec<_>>();
        if entries.is_empty() {
            return;
        }
        let found = self.scan();
        for (id, entry) in entries {
            let Some(_busy) = self.try_begin(&id) else { continue };
            let spots = entry.chats.iter().flat_map(|chat| [false, true].map(|with_hash| (chat, with_hash)));
            let spot = spots.into_iter().find_map(|(chat, with_hash)| {
                let name = chat_folder(&entry.source, chat, with_hash);
                let files = &found.iter().find(|folder| folder.name == name)?.files;
                let book = self.book();
                let owners = book.owners();
                let is_it = |(file, stamp): &&(String, Stamp)| {
                    Some(*stamp) == entry.copy
                        && is_numbered(file, &entry.name())
                        && !owners.contains_key(&(name.clone(), file.as_str()))
                };
                let (file, _) = files.iter().find(is_it)?;
                Some(Spot { chat: chat.clone(), name: file.clone(), with_hash })
            });
            if let Some(entry) = self.book().entries.get_mut(&id).filter(|it| lost(it)) {
                entry.spot = spot;
            }
        }
    }
}

/// The copy in a folder of an earlier version, if nothing else is there that may belong to it.
fn only_file(folder: &Path, name: &str) -> Option<PathBuf> {
    if !is_folder(folder) {
        return None;
    }
    for file in fs::read_dir(folder).ok()? {
        let file = file.ok()?.file_name();
        if !file.to_str().is_some_and(|file| file == name || is_part(file)) {
            return None;
        }
    }
    Some(folder.join(name))
}

#[cfg(unix)]
fn is_same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |path| fs::symlink_metadata(path).ok().map(|info| (info.dev(), info.ino()));
    id(a).is_some() && id(a) == id(b)
}

#[cfg(not(unix))]
fn is_same_file(_: &Path, _: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ago::now,
        files::{
            clean::Rule,
            copies::Source,
            kit::{Kit, age, edit, file, read},
        },
        store,
    };

    fn today() -> u64 {
        now() as u64
    }

    fn dark(number: usize) -> Source {
        file(&format!("/srv/{number}/1-dark.jpg"))
    }

    fn folders(kit: &Kit) -> Vec<String> {
        let names = fs::read_dir(kit.root.join("cache")).unwrap();
        let mut names = names.map(|it| it.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn many_old_copies_move_into_the_folders_of_their_chats() {
        let mut kit = Kit::new();
        let sources = (0..130).map(dark).collect::<Vec<_>>();
        let mut edited = PathBuf::new();
        for (number, source) in sources.iter().enumerate() {
            let path = kit.open_old(source, &[["c1", "c2", "c3"][number % 3]], 3);
            fs::write(&path, number.to_string()).unwrap();
            age(&path, 3);
            kit.copies.book().entries.get_mut(&source.id()).unwrap().copy = Stamp::read(&path);
            edited = if number == 7 { path } else { edited };
        }
        // One of them is edited since, and has as many letters.
        fs::write(&edited, "x").unwrap();
        age(&edited, 2);
        let unknown = kit.put("00000000000000aa/1-dark.jpg", 3);
        let other = kit.put("notes/1-dark.jpg", 3);
        kit.copies.write_down();
        kit.restart();
        let before = kit.copies.overview().0;
        assert_eq!((before.files, before.edited, before.unknown), (131, 1, 1));
        kit.copies.gather(today());
        kit.restart();
        assert_eq!(kit.copies.overview().0, before, "the settings say the same as before");
        assert_eq!(folders(&kit), ["00000000000000aa", "c1", "c2", "c3", "notes"]);
        for (number, source) in sources.iter().enumerate() {
            let copy = kit.copies.ready(source).unwrap();
            assert_eq!(copy.parent().unwrap().file_name().unwrap(), ["c1", "c2", "c3"][number % 3]);
            assert_eq!(read(&copy), if number == 7 { "x".to_owned() } else { number.to_string() });
        }
        assert!(unknown.exists() && other.exists() && kit.loads.get() == 0);
        // The edited one still stays, and what isn't in the record goes by its age.
        kit.copies.clean(Rule::Due(30), today() + 40 * DAY);
        let left = kit.copies.overview().0;
        assert_eq!((left.files, left.edited), (1, 1));
        assert!(other.exists());
    }

    #[test]
    fn what_can_not_move_stays_where_it_is() {
        let kit = Kit::new();
        let sources = (0..5).map(dark).collect::<Vec<_>>();
        let [new, beside, left, linked, moved] = &sources[..] else { panic!() };
        let new = kit.open_old(new, &["c1"], 0);
        let beside = kit.open_old(beside, &["c1"], 3);
        fs::write(beside.with_file_name("1-dark.xcf"), "mine").unwrap();
        let left = kit.open_old(left, &[], 3);
        let gone = kit.open_old(linked, &["c1"], 3);
        fs::remove_file(&gone).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&left, &gone).unwrap();
        let moved = kit.open_old(moved, &["c1"], 3);
        kit.copies.book().entries.values_mut().for_each(|it| it.opened_at = it.opened_at.max(1));
        kit.copies.gather(today());
        assert!(new.exists() && beside.exists() && left.exists() && !moved.exists());
        assert_eq!(fs::symlink_metadata(&gone).is_ok(), cfg!(unix));
        // They are still found there, and keep what protected them.
        assert_eq!(kit.copies.ready(&sources[1]), Some(beside.clone()));
        kit.copies.clean(Rule::Due(7), today() + 400 * DAY);
        assert!(beside.exists());
    }

    /// The app ended after the record was written, or between the two steps of the move.
    #[test]
    fn an_interrupted_move_goes_on() {
        for has_both_names in [false, true] {
            let mut kit = Kit::new();
            let sources = (0..3).map(dark).collect::<Vec<_>>();
            let old = sources.iter().map(|it| kit.open_old(it, &["c1"], 3)).collect::<Vec<_>>();
            edit(&old[1], "mine");
            age(&old[1], 2);
            let root = kit.root.join("cache");
            for (number, source) in sources.iter().enumerate() {
                let place = kit.copies.plan(&root, source.id(), today()).unwrap();
                if has_both_names && number > 0 {
                    fs::hard_link(&place.from, &place.to).unwrap();
                }
            }
            kit.copies.write_down();
            kit.restart();
            assert_eq!(kit.copies.ready(&sources[0]).as_ref(), Some(&old[0]), "it is found meanwhile");
            assert_eq!(read(&kit.copies.ready(&sources[1]).unwrap()), "mine");
            for source in &sources {
                kit.copies.book().entries.get_mut(&source.id()).unwrap().opened_at = today() - 2 * DAY;
            }
            kit.copies.clean(Rule::Due(30), today());
            kit.copies.gather(today());
            assert_eq!(folders(&kit), ["c1"], "{has_both_names}");
            let all = kit.copies.overview().0;
            assert_eq!((all.files, all.edited), (3, 1));
            assert_eq!(read(&kit.copies.ready(&sources[1]).unwrap()), "mine");
        }
    }

    #[test]
    fn a_click_finds_the_file_while_all_move() {
        for _ in 0..5 {
            let kit = Kit::new();
            let sources = (0..60).map(dark).collect::<Vec<_>>();
            sources.iter().for_each(|it| _ = kit.open_old(it, &["c1"], 3));
            let copies = &kit.copies;
            std::thread::scope(|scope| {
                scope.spawn(|| copies.gather(today()));
                scope.spawn(|| copies.clean(Rule::Due(30), today()));
                scope.spawn(|| {
                    for source in sources.iter().rev() {
                        let none = |_: &Path| anyhow::bail!("nothing is downloaded");
                        let use_it = |path: &Path| Ok(fs::read_to_string(path)?);
                        let transfer = crate::files::Transfer::new();
                        assert_eq!(copies.use_file(source, "c1", &transfer, none, use_it).unwrap(), "old");
                    }
                });
            });
            assert_eq!(kit.copies.overview().0.files, 60);
            assert_eq!(kit.copies.overview().0.edited, 0);
        }
    }

    #[test]
    fn nothing_moves_without_a_record_of_it() {
        let mut kit = Kit::new();
        let old = kit.open_old(&dark(0), &["c1"], 3);
        kit.restart();
        block_on(store::finish());
        fs::rename(kit.root.join("state"), kit.root.join("aside")).unwrap();
        fs::write(kit.root.join("state"), "").unwrap();
        kit.copies.gather(today());
        assert_eq!(kit.copies.ready(&dark(0)), Some(old));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_without_permission_keeps_its_file() {
        use std::os::unix::fs::PermissionsExt;
        let kit = Kit::new();
        let old = [0, 1].map(|it| kit.open_old(&dark(it), &["c1"], 3));
        let folder = kit.put("c1/x", 3).parent().unwrap().to_owned();
        fs::set_permissions(&folder, PermissionsExt::from_mode(0o500)).unwrap();
        kit.copies.gather(today());
        let is_root = !old[0].exists();
        fs::set_permissions(&folder, PermissionsExt::from_mode(0o700)).unwrap();
        assert!(is_root || kit.copies.ready(&dark(0)) == Some(old[0].clone()) && old[1].exists());
        kit.copies.gather(today() + DAY);
        assert!(!old[0].exists() && kit.copies.ready(&dark(1)).unwrap().starts_with(&folder));
    }

    /// The version before the folders of the chats keeps the entries, but not the places in them.
    #[test]
    fn copies_are_found_after_an_earlier_version_was_used() {
        let mut kit = Kit::new();
        let sources = (0..3).map(dark).collect::<Vec<_>>();
        for source in &sources {
            kit.copies.note(source, &"c1".into(), today());
            kit.open(source).unwrap();
            age(&kit.cached(source), 1);
        }
        let copies = sources.iter().map(|it| kit.cached(it)).collect::<Vec<_>>();
        for (source, days) in sources.iter().zip(1..) {
            age(&kit.cached(source), days);
            kit.copies.book().entries.get_mut(&source.id()).unwrap().copy = Stamp::read(&kit.cached(source));
        }
        edit(&copies[2], "mine");
        kit.copies.book().entries.values_mut().for_each(|it| it.spot = None);
        kit.copies.write_down();
        kit.restart();
        assert_eq!(kit.copies.ready(&sources[0]), None);
        kit.copies.gather(today());
        assert_eq!(kit.copies.ready(&sources[0]).as_ref(), Some(&copies[0]));
        assert_eq!(kit.copies.ready(&sources[1]).as_ref(), Some(&copies[1]));
        // Nobody can tell whose this one is, so it stays, and the user has it in the settings.
        assert_eq!(kit.copies.ready(&sources[2]), None);
        kit.copies.clean(Rule::Due(7), today() + 400 * DAY);
        assert_eq!(read(&copies[2]), "mine");
        assert_eq!(kit.copies.overview().0.edited, 1);
    }
}
