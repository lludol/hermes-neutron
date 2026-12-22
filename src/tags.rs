//! The status that the Hermes plugin Chat Tags gives to chats: https://github.com/lludol/hermes-chat-tags
//!
//! The plugin runs on the gateway and decides about the tags. This app only shows them.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tag {
    Doing,
    Waiting,
    Later,
    Done,
    Ref,
}

impl Tag {
    const ALL: [Self; 5] = [Self::Doing, Self::Waiting, Self::Later, Self::Done, Self::Ref];

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tag| tag.name().eq_ignore_ascii_case(name))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Doing => "doing",
            Self::Waiting => "waiting",
            Self::Later => "later",
            Self::Done => "done",
            Self::Ref => "ref",
        }
    }

    /// The hue of the color that the plugin gives it.
    pub fn hue(self) -> f32 {
        let degrees = match self {
            Self::Doing => 217.,
            Self::Waiting => 35.,
            Self::Later => 262.,
            Self::Done => 142.,
            Self::Ref => 175.,
        };
        degrees / 360.
    }
}

/// Takes the tag off the end of a title, where the plugin puts it unless it is told not to.
pub fn split(title: &str) -> (&str, Option<Tag>) {
    if let Some((rest, name)) = title.trim_end().rsplit_once('#')
        && let Some(tag) = Tag::parse(name)
        && !rest.trim().is_empty()
    {
        return (rest.trim_end(), Some(tag));
    }
    (title, None)
}

/// The title with its tag, unless it has one already.
pub fn join(title: &str, tag: Option<Tag>) -> String {
    match tag.filter(|_| split(title).1.is_none()) {
        Some(tag) => format!("{title} #{}", tag.name()),
        None => title.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_titles() {
        assert_eq!(split("Fix login (PR #42) #waiting"), ("Fix login (PR #42)", Some(Tag::Waiting)));
        assert_eq!(split("Compare prices #REF "), ("Compare prices", Some(Tag::Ref)));
        for title in ["Fix issue #42", "#done", "All done", "Tags #doing it", "Réunion #été", ""] {
            assert_eq!(split(title), (title, None));
        }
        assert_eq!(join("New name", Some(Tag::Done)), "New name #done");
        assert_eq!(join("New name #ref", Some(Tag::Done)), "New name #ref");
        assert_eq!(join("New name", None), "New name");
    }
}
