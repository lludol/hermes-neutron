//! Copies a file to the clipboard: the picture for a chat or an image editor, and the file for a file manager. What the
//! clipboard then offers to other programs is in `vendor/gpui_platform_linux`.

use super::copies::{Copies, Source};
use crate::picture;
use anyhow::{Context as _, Result, bail};
use gpui::{App, ClipboardEntry, ClipboardItem, Context, ExternalPaths, Image, ImageFormat, SharedString};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

/// The clipboard keeps a picture in memory. A larger one is only copied as a file.
const MAX_PICTURE: u64 = 100 * 1024 * 1024;

/// How long the sign stays that a file was copied.
const SHOWN: Duration = Duration::from_secs(2);

/// How often the app looks whether the desktop took a copy, and how long it waits before each time.
const LOOKS: usize = 5;
const LOOK_DELAY: Duration = Duration::from_millis(100);

/// What the clipboard takes from this app, besides text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Takes {
    /// Pictures and files.
    Files,
    /// GPUI writes no files on macOS and Windows, and there only an item that is nothing but a picture.
    Pictures,
    /// GPUI writes only text on X11.
    Nothing,
}

impl Takes {
    pub fn of(cx: &App) -> Self {
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            return Self::Pictures;
        }
        if cx.compositor_name() == "Wayland" { Self::Files } else { Self::Nothing }
    }
}

fn format(start: &[u8]) -> Option<ImageFormat> {
    picture::mime_type(start).and_then(ImageFormat::from_mime_type)
}

/// A file as the clipboard gets it. It reads the file, so run it off the UI thread.
pub fn read(path: &Path, takes: Takes) -> Result<ClipboardItem> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let cant_read = || format!("Can't read {name}");
    let mut file = File::open(path).with_context(cant_read)?;
    let size = file.metadata().with_context(cant_read)?.len();
    let mut bytes = Vec::new();
    (&mut file).take(16).read_to_end(&mut bytes).with_context(cant_read)?;
    let mut entries = Vec::new();
    if let Some(format) = format(&bytes).filter(|_| size <= MAX_PICTURE) {
        file.take(MAX_PICTURE).read_to_end(&mut bytes).with_context(cant_read)?;
        entries.push(ClipboardEntry::Image(Image::from_bytes(format, bytes)));
    }
    if takes == Takes::Files {
        entries.push(ClipboardEntry::ExternalPaths(ExternalPaths([path.to_owned()].into_iter().collect())));
    }
    if entries.is_empty() {
        bail!("{name} can't be copied as a picture.");
    }
    Ok(ClipboardItem { entries })
}

/// A picture that is in no file.
pub fn pasted(bytes: &[u8]) -> Result<ClipboardItem> {
    let format = format(bytes).context("This picture can't be copied.")?;
    Ok(ClipboardItem::new_image(&Image::from_bytes(format, bytes.to_vec())))
}

/// The only file that an item stands for.
pub fn path_in(item: &ClipboardItem) -> Option<&Path> {
    item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => paths.paths().first().map(PathBuf::as_path),
        _ => None,
    })
}

/// What became of a copy.
pub enum Told {
    Copied,
    /// The sign that it was copied goes again.
    Over,
    Failed(SharedString),
}

/// Gives an item to the clipboard, and tells what became of it. The desktop only takes it from the program that the
/// user is in, and nothing says that it didn't, so the app looks whether it is there.
pub fn give<V: 'static>(
    item: ClipboardItem,
    cx: &mut Context<V>,
    tell: impl Fn(&mut V, Told, &mut Context<V>) + 'static,
) {
    cx.spawn(async move |this, cx| {
        let is_in_front = cx.update(|cx| {
            let is_in_front = cx.active_window().is_some();
            if is_in_front {
                cx.write_to_clipboard(item.clone());
            }
            is_in_front
        });
        let mut is_there = is_in_front && cfg!(not(target_os = "linux"));
        for _ in 0..if is_in_front && !is_there { LOOKS } else { 0 } {
            cx.background_executor().timer(LOOK_DELAY).await;
            is_there = cx.update(|cx| cx.read_from_clipboard().is_some_and(|it| it == item));
            if is_there {
                break;
            }
        }
        if !is_there {
            let why = match is_in_front {
                // Something else was copied after the click, and the desktop keeps that.
                true => "It wasn't copied, since the clipboard didn't take it. Copy it again.",
                false => "It wasn't copied, since the app wasn't in front. Copy it again.",
            };
            this.update(cx, |this, cx| tell(this, Told::Failed(why.into()), cx)).ok();
            return;
        }
        if let Some(path) = path_in(&item) {
            cx.update(|cx| Copies::of(cx).set_clipped(path));
        }
        this.update(cx, |this, cx| tell(this, Told::Copied, cx)).ok();
        cx.background_executor().timer(SHOWN).await;
        this.update(cx, |this, cx| tell(this, Told::Over, cx)).ok();
    })
    .detach();
}

/// After a copy was saved, it isn't any more where the clipboard says that it is. So the clipboard gets its new place,
/// if it still has the file.
pub fn follow(source: &Source, saved: &Path, cx: &mut App) {
    let copies = Copies::of(cx);
    let Some(old) = copies.clipped(source).filter(|old| old != saved) else { return };
    if cx.active_window().is_none() {
        return;
    }
    let Some(item) = cx.read_from_clipboard().filter(|item| path_in(item) == Some(&*old)) else { return };
    cx.write_to_clipboard(moved(item, saved));
    copies.set_clipped(saved);
}

fn moved(mut item: ClipboardItem, path: &Path) -> ClipboardItem {
    for entry in &mut item.entries {
        if let ClipboardEntry::ExternalPaths(paths) = entry {
            *paths = ExternalPaths([path.to_owned()].into_iter().collect());
        }
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::kit::Kit;
    use std::fs;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 1, 2, 3];

    fn picture(item: &ClipboardItem) -> Option<(ImageFormat, &[u8])> {
        item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some((image.format, image.bytes())),
            _ => None,
        })
    }

    #[test]
    fn a_picture_is_copied_whole_and_as_a_file() {
        let kit = Kit::new();
        let path = kit.root.join("ü.txt");
        // Its bytes say what it is, and not its name.
        let bytes = [PNG, &[7; 100_000]].concat();
        fs::write(&path, &bytes).unwrap();
        let item = read(&path, Takes::Files).unwrap();
        assert_eq!(picture(&item), Some((ImageFormat::Png, &bytes[..])));
        assert_eq!(path_in(&item), Some(&*path));
        // Two parts would be written as no picture there.
        let alone = read(&path, Takes::Pictures).unwrap();
        assert!(picture(&alone).is_some() && alone.entries().len() == 1);
    }

    #[test]
    fn another_file_is_only_a_file() {
        let kit = Kit::new();
        for (name, text) in [("a.png", "no picture"), ("empty", "")] {
            let path = kit.root.join(name);
            fs::write(&path, text).unwrap();
            let item = read(&path, Takes::Files).unwrap();
            assert!(picture(&item).is_none() && path_in(&item) == Some(&path));
            assert!(read(&path, Takes::Pictures).is_err());
        }
        let error = read(&kit.root.join("gone.png"), Takes::Files).unwrap_err();
        assert_eq!(error.to_string(), "Can't read gone.png");
    }

    #[test]
    fn a_pasted_picture_has_no_file() {
        let item = pasted(PNG).unwrap();
        assert!(picture(&item) == Some((ImageFormat::Png, PNG)) && path_in(&item).is_none());
        assert!(pasted(b"text").is_err());
    }

    #[test]
    fn a_moved_file_keeps_its_picture() {
        let kit = Kit::new();
        let path = kit.root.join("a.png");
        fs::write(&path, PNG).unwrap();
        let item = moved(read(&path, Takes::Files).unwrap(), Path::new("/new/a.png"));
        assert_eq!(path_in(&item), Some(Path::new("/new/a.png")));
        assert_eq!(picture(&item), Some((ImageFormat::Png, PNG)));
    }
}
