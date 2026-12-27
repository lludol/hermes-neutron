//! Changed: this file is new. What an item of the clipboard is offered as to other programs, and what they get. The app
//! runs its tests with `tests/vendor.rs`.

use gpui::{ClipboardEntry, ClipboardItem};
use std::{os::unix::ffi::OsStrExt, path::Path};

/// Text mime types that we'll offer to other programs.
pub(crate) const TEXT_MIME_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
pub(crate) const FILE_LIST_MIME_TYPE: &str = "text/uri-list";

/// How the file managers of GNOME, Cinnamon, MATE and Xfce know copied files from cut ones.
const COPIED_FILES_MIME_TYPE: &str = "x-special/gnome-copied-files";

/// Whether the item has something else than text.
fn has_more_than_text(item: &ClipboardItem) -> bool {
    let is_text = |entry: &ClipboardEntry| matches!(entry, ClipboardEntry::String(_));
    !item.entries().iter().all(is_text)
}

/// The text that is really in the item. `ClipboardItem::text` falls back to the paths of files.
fn own_text(item: &ClipboardItem) -> String {
    let texts = item.entries().iter().filter_map(|entry| match entry {
        ClipboardEntry::String(string) => Some(string.text().as_str()),
        _ => None,
    });
    texts.collect()
}

/// The addresses of the files in the item. Only an absolute path has one.
fn file_urls(item: &ClipboardItem) -> Vec<String> {
    let paths = item.entries().iter().filter_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
        _ => None,
    });
    paths.flatten().filter(|path| path.is_absolute()).map(|path| file_url(path)).collect()
}

/// Encodes all but the letters, digits and signs that mean only themselves in any address.
fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.as_os_str().as_bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                url.push(char::from(*byte));
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// The types that an item is offered as. An item of text is offered as in the release. Another one gets no
/// type of text if it has none, not even for the path of a file: programs that see a text take it, and not the picture.
pub(crate) fn offered_mime_types(item: &ClipboardItem) -> Vec<&'static str> {
    if !has_more_than_text(item) {
        return TEXT_MIME_TYPES.to_vec();
    }
    let mut types = Vec::new();
    for entry in item.entries() {
        if let ClipboardEntry::Image(image) = entry
            && !types.contains(&image.format.mime_type())
        {
            types.push(image.format.mime_type());
        }
    }
    if !file_urls(item).is_empty() {
        types.extend([FILE_LIST_MIME_TYPE, COPIED_FILES_MIME_TYPE]);
    }
    if !own_text(item).is_empty() {
        types.extend(TEXT_MIME_TYPES);
    }
    types
}

/// What a program gets that asks for one of these types.
pub(crate) fn content_for(item: &ClipboardItem, mime_type: &str) -> Option<Vec<u8>> {
    if !has_more_than_text(item) {
        return item.text().map(String::into_bytes);
    }
    let urls = || Some(file_urls(item)).filter(|urls| !urls.is_empty());
    match mime_type {
        FILE_LIST_MIME_TYPE => urls()
            .map(|urls| urls.iter().flat_map(|url| [url.as_str(), "\r\n"]).collect::<String>().into_bytes()),
        COPIED_FILES_MIME_TYPE => urls().map(|urls| format!("copy\n{}", urls.join("\n")).into_bytes()),
        _ if TEXT_MIME_TYPES.contains(&mime_type) => {
            Some(own_text(item).into_bytes()).filter(|text| !text.is_empty())
        }
        _ => item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) if image.format.mime_type() == mime_type => {
                Some(image.bytes.clone())
            }
            _ => None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ClipboardString, ExternalPaths, Image, ImageFormat};
    use std::{ffi::OsStr, path::PathBuf};

    fn image() -> ClipboardEntry {
        ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, b"\x89PNG".to_vec()))
    }

    fn files(paths: &[&str]) -> ClipboardEntry {
        ClipboardEntry::ExternalPaths(ExternalPaths(paths.iter().map(PathBuf::from).collect()))
    }

    fn text(text: &str) -> ClipboardEntry {
        ClipboardEntry::String(ClipboardString::new(text.into()))
    }

    fn item(entries: &[ClipboardEntry]) -> ClipboardItem {
        ClipboardItem { entries: entries.to_vec() }
    }

    fn sent(item: &ClipboardItem, mime_type: &str) -> Option<String> {
        content_for(item, mime_type).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    fn decoded(url: &str) -> PathBuf {
        let mut parts = url.strip_prefix("file://").unwrap().split('%');
        let mut bytes = parts.next().unwrap().as_bytes().to_vec();
        for part in parts {
            bytes.push(u8::from_str_radix(&part[..2], 16).unwrap());
            bytes.extend(part[2..].bytes());
        }
        PathBuf::from(OsStr::from_bytes(&bytes))
    }

    #[test]
    fn a_name_can_have_any_byte() {
        let bytes = [b"/".as_slice(), &(1..=255).filter(|it| *it != b'/').collect::<Vec<_>>()].concat();
        let path = Path::new(OsStr::from_bytes(&bytes));
        assert!(file_url(path).bytes().all(|it| it.is_ascii_graphic()));
        assert_eq!(decoded(&file_url(path)), path);
    }

    #[test]
    fn text_is_offered_and_sent_as_before() {
        for text_item in [item(&[text("Grüße\n")]), item(&[text("Grü"), text("ße\n")])] {
            assert_eq!(offered_mime_types(&text_item), TEXT_MIME_TYPES);
            for mime_type in TEXT_MIME_TYPES {
                assert_eq!(sent(&text_item, mime_type).as_deref(), Some("Grüße\n"));
            }
        }
        // The release offers text for these too, and sends nothing.
        for empty in [item(&[]), item(&[text("")])] {
            assert_eq!(offered_mime_types(&empty), TEXT_MIME_TYPES);
            assert_eq!(sent(&empty, "text/plain"), None);
        }
    }

    #[test]
    fn a_picture_is_offered_as_itself() {
        let picture = item(&[image()]);
        assert_eq!(offered_mime_types(&picture), ["image/png"]);
        assert_eq!(content_for(&picture, "image/png").unwrap(), b"\x89PNG");
        for other in ["image/jpeg", "text/plain", "text/uri-list", "x-special/gnome-copied-files", ""] {
            assert_eq!(content_for(&picture, other), None, "{other}");
        }
    }

    #[test]
    fn a_file_has_no_text() {
        let file = item(&[files(&["/a/b.pdf"])]);
        assert_eq!(offered_mime_types(&file), ["text/uri-list", "x-special/gnome-copied-files"]);
        assert_eq!(sent(&file, "text/uri-list").unwrap(), "file:///a/b.pdf\r\n");
        assert_eq!(sent(&file, "x-special/gnome-copied-files").unwrap(), "copy\nfile:///a/b.pdf");
        assert_eq!(sent(&file, "text/plain"), None);
    }

    #[test]
    fn a_picture_with_its_file_is_both() {
        let both = item(&[image(), files(&["/a/b.png"])]);
        let types = ["image/png", "text/uri-list", "x-special/gnome-copied-files"];
        assert_eq!(offered_mime_types(&both), types);
        assert_eq!(content_for(&both, "image/png").unwrap(), b"\x89PNG");
        assert_eq!(sent(&both, "text/uri-list").unwrap(), "file:///a/b.png\r\n");
        // A text that is really there is offered too.
        let all = item(&[image(), text("Hi"), files(&["/a/b.png"])]);
        assert_eq!(offered_mime_types(&all)[3..], TEXT_MIME_TYPES);
        assert_eq!(sent(&all, "UTF8_STRING").unwrap(), "Hi");
    }

    #[test]
    fn addresses_are_encoded_and_lead_back() {
        let paths =
            ["/a b/ü é.png", "/100%/#1?.txt", "/line\nend\r.txt", "/it's \"q\"/日本.md", "/%20/file://x"];
        let list = sent(&item(&[files(&paths)]), "text/uri-list").unwrap();
        assert!(list.is_ascii() && list.ends_with("\r\n"));
        let lines = list.split_terminator("\r\n").collect::<Vec<_>>();
        assert_eq!(lines[0], "file:///a%20b/%C3%BC%20%C3%A9.png");
        assert_eq!(lines[1], "file:///100%25/%231%3F.txt");
        assert_eq!(lines[2], "file:///line%0Aend%0D.txt");
        assert_eq!(lines.iter().map(|line| decoded(line)).collect::<Vec<_>>(), paths.map(PathBuf::from));
        let copied = sent(&item(&[files(&paths)]), "x-special/gnome-copied-files").unwrap();
        assert_eq!(copied, format!("copy\n{}", lines.join("\n")));
        // Without a whole path there is no address, and nothing is offered.
        assert!(offered_mime_types(&item(&[files(&["b.png"])])).is_empty());
    }
}
