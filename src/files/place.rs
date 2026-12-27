//! The names of the folders of chats in the cache, and of the files in them. All of it is computed from what the record
//! says, so that a wrong record leads to no other file.

use super::copies::{Source, safe_name};
use gpui::SharedString;
use serde::{Deserialize, Serialize};

/// The longest id that is the name of a folder as it is, and how much of any other one is in its name.
const MAX_ID: usize = 64;
const MAX_READABLE: usize = 40;

/// The longest name of a file that all file systems take, in bytes.
const MAX_NAME: usize = 255;

/// Windows has no files with these names.
const RESERVED: [&str; 4] = ["con", "prn", "aux", "nul"];

/// What file managers put into each folder that they show. It says nothing about the files there.
const LITTER: [&str; 4] = [".directory", ".ds_store", "thumbs.db", "desktop.ini"];

/// Where a copy is: in the folder of the chat or group that opened it first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Spot {
    pub(super) chat: SharedString,
    /// The name of the file there. It has a number if another file had the name already.
    pub(super) name: String,
    /// Another chat with this id, such as one of another machine, has the folder with the plain name.
    #[serde(default)]
    pub(super) with_hash: bool,
}

impl Spot {
    /// Whether the app itself could have chosen this for a file.
    pub(super) fn is_for(&self, source: &Source) -> bool {
        let base = source.file_name();
        safe_name(&self.name) == self.name && is_numbered(&self.name, &base)
    }

    pub(super) fn folder(&self, source: &Source) -> String {
        chat_folder(source, &self.chat, self.with_hash)
    }
}

/// The folder of one file, as earlier versions made it: [`Source::id`], 16 hexadecimal digits.
pub(super) fn is_id(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|it| matches!(it, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_simple(name: &str) -> bool {
    let is_letter = |it: u8| it.is_ascii_lowercase() || it.is_ascii_digit();
    let port = name.strip_prefix("com").or(name.strip_prefix("lpt"));
    let is_reserved = RESERVED.contains(&name)
        || port.is_some_and(|it| it.len() == 1 && it.bytes().all(|it| it.is_ascii_digit()));
    name.bytes().next().is_some_and(is_letter)
        && name.bytes().all(|it| is_letter(it) || matches!(it, b'-' | b'_'))
        && !is_reserved
}

/// Whether an id can be the name of a folder as it is. One with large letters can't, since some file systems take it for
/// the one with small letters.
pub(super) fn is_plain(id: &str) -> bool {
    id.len() <= MAX_ID && is_simple(id) && !is_id(id)
}

/// The folder of a chat or group. The id comes from a server, so it is the name only if it is harmless. Any other name
/// has a dot and a hash at its end, which no plain one has. It must never change, or the app doesn't find its copies.
pub(super) fn chat_folder(source: &Source, chat: &str, with_hash: bool) -> String {
    if !with_hash && is_plain(chat) {
        return chat.to_owned();
    }
    let letter =
        |it: char| if it.is_ascii_alphanumeric() || it == '-' { it.to_ascii_lowercase() } else { '_' };
    let readable = chat.chars().take(MAX_READABLE).map(letter).collect::<String>();
    let readable = readable.trim_matches(['_', '-']);
    let readable = if is_simple(readable) { readable } else { "chat" };
    format!("{readable}.{}", source.hash(chat))
}

/// Whether a folder has a name that the app gives to one of a chat.
pub(super) fn is_chat_folder(name: &str) -> bool {
    let is_marked = |(readable, hash): (&str, &str)| is_simple(readable) && is_id(hash);
    is_plain(name) || name.len() <= MAX_ID && name.rsplit_once('.').is_some_and(is_marked)
}

/// The name without its ending, and the ending with its dot.
pub(super) fn split_name(name: &str) -> (&str, &str) {
    name.rfind('.').map_or((name, ""), |dot| name.split_at(dot))
}

/// The name for another file of the same name: “a (2).txt”. A long one loses the end of its stem, and never its ending.
pub(super) fn numbered(name: &str, count: usize) -> String {
    if count == 0 {
        return name.to_owned();
    }
    let (stem, extension) = split_name(name);
    let end = format!(" ({count}){extension}");
    let stem = &stem[..stem.floor_char_boundary(MAX_NAME.saturating_sub(end.len()))];
    format!("{stem}{end}")
}

/// Whether a name is `base`, or is made of it by [`numbered`].
pub(super) fn is_numbered(name: &str, base: &str) -> bool {
    let start = name.strip_suffix(split_name(base).1).and_then(|it| it.strip_suffix(')'));
    let count = start.and_then(|it| it.rsplit_once(" (")).and_then(|(_, count)| count.parse::<usize>().ok());
    name == base || count.is_some_and(|count| count > 0 && numbered(base, count) == name)
}

/// Whether a file that a program put into the folder may belong to this copy, such as `a.jpg~`, `.a.jpg.swp` or `a.png`
/// to `a.jpg`. It rather says so once too often, since then both stay.
pub(super) fn is_beside(other: &str, copy: &str) -> bool {
    let stem = |name: &str| split_name(name).0.trim_matches(['.', '~', '#', '_', ' ']).to_lowercase();
    let (its, own) = (stem(other), stem(copy));
    other.to_lowercase().contains(&own) || its.chars().count() > 2 && own.contains(&its)
}

pub(super) fn is_litter(name: &str) -> bool {
    LITTER.contains(&&*name.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{files::kit::file, random};
    use proptest::prelude::*;
    use std::collections::HashSet;

    fn folder(chat: &str) -> String {
        chat_folder(&file("/a.txt"), chat, false)
    }

    #[test]
    fn a_harmless_id_is_the_name_of_the_folder() {
        for id in ["20261226_171408_ab12cd", "5f0c1a52-7d3e-4b7a-9c55-0a1b2c3d4e5f", "demo-1", "7"] {
            assert_eq!(folder(id), id);
        }
        // This must never change, or the app doesn't find its copies any more.
        assert_eq!(folder("Über/../x"), "ber____x.2e25d76d23a2f74f");
    }

    #[test]
    fn a_strange_id_leads_nowhere_else() {
        let long = "a".repeat(5000);
        let ids = [
            "", ".", "..", "../..", "/etc", ".hidden", "-rf", "a/b", "a\\b", "con", "COM1", "nul", "a.", "a ",
        ];
        // The last ones look like the folders of an earlier version, or like a name with a hash.
        let others = ["a\0b", "日本", &long, "Abc", "aBc", "0123456789abcdef", "abc.0123456789abcdef"];
        let all = ids.iter().chain(&others).map(|id| folder(id)).collect::<Vec<_>>();
        for name in &all {
            assert!(is_chat_folder(name) && !is_plain(name) && !is_id(name) && name.len() < 64, "{name}");
        }
        let small = all.iter().map(|name| name.to_lowercase()).collect::<HashSet<_>>();
        assert_eq!(small.len(), all.len(), "each has its own, also if the case doesn't count");
        assert!(folder("Abc").starts_with("abc.") && !small.contains(&folder("abc")));
    }

    #[test]
    fn the_same_id_elsewhere_has_another_hash() {
        let of = |machine: &'static str, profile| {
            chat_folder(&Source::in_chat(&machine.into(), &profile, "/a"), "c1", true)
        };
        let group = chat_folder(&Source::in_group(&"c1".into(), "f", "a"), "c1", true);
        let all =
            [of("a", "work".into()), of("b", "work".into()), of("a", "home".into()), group, "c1".into()];
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), all.len());
        assert_eq!(of("a", "work".into()), of("a", "work".into()));
    }

    #[test]
    fn numbers_stay_before_the_ending() {
        let names = [0, 2, 13].map(|count| numbered("1-dark.jpg", count));
        assert_eq!(names, ["1-dark.jpg", "1-dark (2).jpg", "1-dark (13).jpg"]);
        assert!(names.iter().all(|name| is_numbered(name, "1-dark.jpg")));
        for wrong in
            ["1-dark (02).jpg", "1-dark (0).jpg", "1-dark (x).jpg", "1-dark.jpg (2)", "other.jpg", ""]
        {
            assert!(!is_numbered(wrong, "1-dark.jpg"), "{wrong}");
        }
        let long = numbered(&format!("{}.jpg", "é".repeat(125)), 2);
        assert!(long.len() <= MAX_NAME && long.ends_with("é (2).jpg"));
    }

    #[test]
    fn knows_what_a_program_puts_beside_a_copy() {
        for other in
            ["x.jpg~", ".x.jpg.swp", ".~lock.x.jpg#", "x.png", "X-edited.jpg", "x_files", "x.jpg.xmp"]
        {
            assert!(is_beside(other, "x.jpg"), "{other}");
        }
        assert!(is_beside("holiday.xcf", "holiday (2).jpg"), "the number may be missing");
        assert!(!is_beside("notes.txt", "holiday.jpg") && !is_beside(".a", "holiday.jpg"));
    }

    proptest! {
        #[test]
        fn any_id_gives_a_safe_folder(id in random::text(&["..", "/", "\\", ".", "COM1", "0123456789abcdef"])) {
            let name = folder(&id);
            prop_assert!(is_chat_folder(&name) && !is_id(&name) && name.len() <= MAX_ID);
            prop_assert_eq!(safe_name(&name), name);
        }

        #[test]
        fn any_name_can_have_a_number(name in random::text(&[".", " (2)", ")", "é.jpg"]), count in 0..2000_usize) {
            let base = safe_name(&name);
            let numbered = numbered(&base, count);
            prop_assert!(is_numbered(&numbered, &base));
            let (stem, extension) = split_name(&base);
            // Nothing of a short name is lost.
            prop_assert!(numbered.starts_with(stem) && numbered.ends_with(extension));
        }
    }
}
