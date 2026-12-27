//! A file that the user adds to a message.

use crate::{
    picture::{self, Picture},
    refs,
};
use anyhow::{Context, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use gpui::{App, ClipboardEntry, ClipboardItem, PathPromptOptions, SharedString};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const MB: usize = 1024 * 1024;
const GB: usize = 1024 * MB;

/// The gateway takes no larger image.
const MAX_IMAGE: usize = 25 * MB;

/// The gateway takes larger files, but a slow connection would be lost before one has arrived.
const MAX_FILE: usize = 50 * MB;

#[derive(Clone)]
pub struct Attachment {
    /// Names it in the message that is shown until Hermes has stored the message.
    pub key: String,
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
    /// The type of an image. Hermes sees images, and reads other files with its tools.
    pub image_type: Option<&'static str>,
    pub picture: Option<Picture>,
    /// Where the user has the file, unless it was pasted.
    pub path: Option<PathBuf>,
}

impl Attachment {
    /// Reads a file. This can take a while, so run it off the UI thread.
    pub fn read(path: &Path) -> Result<Self> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let info = fs::metadata(path).with_context(|| format!("Can't read {name}"))?;
        if !info.is_file() {
            bail!("{name} is not a file, so it can't be attached.");
        }
        check_size(&name, info.len() as usize, MAX_FILE)?;
        let bytes = fs::read(path).with_context(|| format!("Can't read {name}"))?;
        Self::new(name, bytes, Some(path.to_owned()))
    }

    pub fn new(name: String, bytes: Vec<u8>, path: Option<PathBuf>) -> Result<Self> {
        let image_type = picture::mime_type(&bytes);
        check_size(&name, bytes.len(), if image_type.is_some() { MAX_IMAGE } else { MAX_FILE })?;
        // An image that can't be shown can still be sent.
        let picture = image_type.and_then(|_| Picture::decode(&bytes).ok());
        // A backtick would end the path in the message.
        let key = format!("{}/{}", uuid::Uuid::new_v4(), name.replace(['`', '\n'], "_"));
        Ok(Self { key, name, bytes: Arc::new(bytes), image_type, picture, path })
    }

    /// How the message names it.
    pub fn reference(&self) -> String {
        match self.image_type {
            Some(_) => refs::image_reference(&self.key),
            None => refs::file_reference(&self.key),
        }
    }

    pub fn data_url(&self) -> String {
        let kind = self.image_type.unwrap_or("application/octet-stream");
        format!("data:{kind};base64,{}", BASE64_STANDARD.encode(self.bytes.as_slice()))
    }
}

/// Reads the files that go with a message. This can take a while, so it runs off the UI thread.
pub type Read = Box<dyn FnOnce() -> Vec<Result<Attachment>> + Send>;

pub fn from_paths(paths: Vec<PathBuf>) -> Read {
    Box::new(move || paths.iter().map(|path| Attachment::read(path)).collect())
}

/// The images and files of the clipboard. If there are none, the message box pastes the text.
pub fn from_clipboard(item: &ClipboardItem) -> Option<Read> {
    let has_text = item.text().is_some_and(|text| !text.trim().is_empty());
    let picture = item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::Image(image) => Some(image.clone()),
        _ => None,
    });
    item.entries().iter().find_map(|entry| match entry {
        // A picture that was copied in this app is there as both, and is attached once, with its name.
        ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => {
            let (paths, picture) = (paths.paths().to_vec(), picture.clone());
            let read: Read = Box::new(move || match (&paths[..], picture) {
                // The file may be gone since, but the clipboard still has the picture.
                ([path], Some(picture)) if !path.exists() => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    vec![Attachment::new(name, picture.bytes, None)]
                }
                _ => from_paths(paths)(),
            });
            Some(read)
        }
        // Programs that copy text often add a picture of it.
        ClipboardEntry::Image(image) if !has_text => {
            let image = image.clone();
            let name = format!("Pasted image.{}", image.format.extension());
            Some(Box::new(move || vec![Attachment::new(name, image.bytes, None)]))
        }
        _ => None,
    })
}

/// Lets the user pick files. There are none if the user closes the picker.
pub fn pick(cx: &App) -> impl Future<Output = Result<Option<Vec<PathBuf>>, SharedString>> + use<> {
    let options = PathPromptOptions { files: true, directories: false, multiple: true, prompt: None };
    let paths = cx.prompt_for_paths(options);
    async move {
        let paths = paths.await.unwrap_or(Ok(None));
        paths.map_err(|error| format!("Can't show the file picker: {error:#}").into())
    }
}

fn check_size(name: &str, size: usize, max: usize) -> Result<()> {
    if size > max {
        bail!("{name} is larger than {} MB.", max / MB);
    }
    Ok(())
}

pub fn readable_size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..MB => format!("{} KB", bytes / 1024),
        MB..GB => format!("{:.1} MB", bytes as f64 / MB as f64),
        _ => format!("{:.1} GB", bytes as f64 / GB as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ClipboardString, ExternalPaths, Image, ImageFormat};

    #[test]
    fn describes_a_file() {
        let file = Attachment::new("a`b.txt".into(), b"hi".to_vec(), None).unwrap();
        assert_eq!(file.data_url(), "data:application/octet-stream;base64,aGk=");
        assert_eq!(refs::split_message(&file.reference()).0, [file.key]);
        assert_eq!([5, 2048, 3 * MB / 2].map(readable_size), ["5 B", "2 KB", "1.5 MB"]);
    }

    #[test]
    fn refuses_folders_and_large_files() {
        let error = Attachment::read(&std::env::temp_dir()).err().unwrap().to_string();
        assert!(error.ends_with("is not a file, so it can't be attached."), "{error}");
        let mut image = vec![0; MAX_IMAGE + 1];
        image[..3].copy_from_slice(&[0xff, 0xd8, 0xff]);
        let error = Attachment::new("a.jpg".into(), image, None).err().unwrap().to_string();
        assert_eq!(error, "a.jpg is larger than 25 MB.");
    }

    #[test]
    fn text_goes_before_its_picture() {
        let image = ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, b"a".to_vec()));
        let text = ClipboardEntry::String(ClipboardString::new("Hi".into()));
        let path = std::env::temp_dir().join("no such file");
        let paths = ClipboardEntry::ExternalPaths(ExternalPaths([path].into_iter().collect()));
        let read = |entries: &[&ClipboardEntry]| {
            let entries = entries.iter().map(|&it| it.clone()).collect();
            from_clipboard(&ClipboardItem { entries }).map(|read| read())
        };
        assert_eq!(read(&[&image]).unwrap()[0].as_ref().unwrap().name, "Pasted image.png");
        assert!(read(&[&text]).is_none() && read(&[&text, &image]).is_none() && read(&[]).is_none());
        assert!(read(&[&text, &paths]).unwrap()[0].is_err());
    }

    #[test]
    fn a_picture_with_its_file_is_attached_once() {
        let path = std::env::temp_dir().join(format!("hermes-neutron-test-{}.png", uuid::Uuid::new_v4()));
        let image = ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, b"picture".to_vec()));
        let file = ClipboardEntry::ExternalPaths(ExternalPaths([path.clone()].into_iter().collect()));
        let item = ClipboardItem { entries: vec![image, file] };
        let read = || {
            let mut files = from_clipboard(&item).unwrap()();
            assert_eq!(files.len(), 1);
            files.remove(0).unwrap()
        };
        let name = path.file_name().unwrap().to_str().unwrap();
        // Without the file, there is still the picture.
        let alone = read();
        assert_eq!((&*alone.name, &**alone.bytes, alone.path), (name, &b"picture"[..], None));
        fs::write(&path, "the file").unwrap();
        let whole = read();
        fs::remove_file(&path).unwrap();
        assert_eq!((&*whole.name, &**whole.bytes, whole.path), (name, &b"the file"[..], Some(path.clone())));
    }
}
