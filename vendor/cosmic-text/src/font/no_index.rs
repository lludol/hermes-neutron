// Not in the release, see vendor/README.md.

//! Stands in for `index.rs` where there is no index to read.

pub(crate) enum Index {}

impl Index {
    #[cfg(feature = "std")]
    pub(crate) fn load(_: &mut fontdb::Database) -> Option<Self> {
        None
    }

    pub(crate) fn varies_to(&self, _: fontdb::ID, _: f32) -> Option<bool> {
        match *self {}
    }

    pub(crate) fn may_draw(&self, _: fontdb::ID, _: &str) -> bool {
        match *self {}
    }
}
