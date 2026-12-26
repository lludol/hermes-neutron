//! A cache, a folder of downloads and a record of their own for a test.

use super::{
    copies::{Copies, Source, Stamp},
    transfer::Transfer,
};
use anyhow::Result;
use std::{
    cell::Cell,
    fs::{self, File},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// What Hermes sends.
pub const SENT: &str = "from Hermes";

pub struct Kit {
    pub root: PathBuf,
    pub copies: Copies,
    /// How often a file was downloaded.
    pub loads: Cell<usize>,
}

impl Drop for Kit {
    fn drop(&mut self) {
        futures::executor::block_on(crate::store::finish());
        fs::remove_dir_all(&self.root).ok();
    }
}

impl Kit {
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        Self { copies: Self::start(&root), root, loads: Cell::new(0) }
    }

    fn start(root: &Path) -> Copies {
        let place = |name: &str| Some(root.join(name));
        Copies::new(place("cache"), place("downloads/Hermes"), place("state/files.json"))
    }

    /// The app ends and starts again.
    pub fn restart(&mut self) {
        self.copies.finish();
        futures::executor::block_on(crate::store::finish());
        self.copies = Self::start(&self.root);
    }

    pub fn load(&self, part: &Path) -> Result<()> {
        self.loads.set(self.loads.get() + 1);
        Ok(fs::write(part, SENT)?)
    }

    pub fn open(&self, source: &Source) -> Result<PathBuf> {
        self.copies.open(source, &Transfer::new(), |part| self.load(part))
    }

    pub fn save(&self, source: &Source) -> Result<PathBuf> {
        self.copies.save(source, &Transfer::new(), |part| self.load(part))
    }

    pub fn cached(&self, source: &Source) -> PathBuf {
        self.root.join("cache").join(source.id()).join(source.file_name())
    }

    /// Puts a file into the cache that the app knows nothing of, `days` ago.
    pub fn put(&self, path: &str, days: u64) -> PathBuf {
        let path = self.root.join("cache").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "old").unwrap();
        age(&path, days);
        age(path.parent().unwrap(), days);
        path
    }
}

pub fn file(path: &str) -> Source {
    Source::in_chat(&"home".into(), &"work".into(), path)
}

/// Makes a file or a folder older.
pub fn age(path: &Path, days: u64) {
    let time = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60 + 60);
    File::open(path).unwrap().set_modified(time).unwrap();
}

/// Changes a file as a program does, at another time than the download.
pub fn edit(path: &Path, text: &str) {
    let before = Stamp::read(path);
    fs::write(path, text).unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(1))
        .unwrap();
    assert_ne!(Stamp::read(path), before);
}

pub fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}
