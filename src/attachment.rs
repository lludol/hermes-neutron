//! A file that the user adds to a message.

use crate::{
    picture::{self, Picture},
    refs,
};
use anyhow::{Context, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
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
}
