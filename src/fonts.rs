//! The fonts on this computer, of which the user can pick one for text, one for code and one for the terminal.

use gpui::{App, IntoElement, ParentElement, SharedString, Styled, Window, div};
use gpui_kit::component::searchable_list::SearchableListItem;
use std::collections::{BTreeMap, HashSet};
use ttf_parser::{Face, Tag};

/// The name in the lists that stands for no choice.
const DEFAULT: &str = "Default";

/// What a font can be used for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Text.
    Sans,
    /// Code, since all letters have the same width.
    Mono,
    /// Neither: serifs, handwriting, decoration, and what says nothing about itself.
    Other,
}

/// A font in a list. The one without a name is that of the system, and is of every kind.
#[derive(Clone)]
pub struct Font {
    name: Option<SharedString>,
    kind: Option<Kind>,
    /// What the one without a name is called.
    unnamed: &'static str,
}

impl Font {
    pub fn is(&self, kind: Kind) -> bool {
        self.kind.is_none_or(|it| it == kind)
    }

    /// Calls the one without a name so, for a list in which no choice means something else.
    pub fn unnamed_as(self, unnamed: &'static str) -> Self {
        Self { unnamed, ..self }
    }
}

impl SearchableListItem for Font {
    type Value = Option<SharedString>;

    fn title(&self) -> SharedString {
        self.name.clone().unwrap_or(self.unnamed.into())
    }

    /// Each name shows what its font looks like.
    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let title = div().truncate().child(self.title());
        match &self.name {
            Some(name) => title.font_family(name.clone()),
            None => title,
        }
    }

    fn value(&self) -> &Self::Value {
        &self.name
    }
}

/// Reads which fonts there are. This looks into a file of each, so it belongs into the background.
pub fn installed() -> Vec<Font> {
    let fonts = all_faces();
    let mut seen = HashSet::new();
    let faces = fonts.faces().filter_map(|face| {
        let name = &face.families.first()?.0;
        // One style of a font tells enough.
        seen.insert(name).then_some(())?;
        let kind =
            fonts.with_face_data(face.id, |data, index| kind_of(&Face::parse(data, index).ok()?))??;
        Some((name.clone(), kind))
    });
    sorted(faces)
}

/// All styles of all fonts, from where GPUI has them too. That opens no file if fontconfig knows them.
#[cfg(target_os = "linux")]
pub fn all_faces() -> fontdb::Database {
    cosmic_text::FontSystem::new().into_locale_and_db().1
}

#[cfg(not(target_os = "linux"))]
pub fn all_faces() -> fontdb::Database {
    let mut fonts = fontdb::Database::new();
    fonts.load_system_fonts();
    fonts
}

/// It is none for a font without letters, such as one of icons.
fn kind_of(face: &Face) -> Option<Kind> {
    if has_fixed_width(face)? {
        return Some(Kind::Mono);
    }
    let table = face.raw_face().table(Tag::from_bytes(b"OS/2")).unwrap_or_default();
    Some(described_kind(table).unwrap_or(Kind::Other))
}

/// What a font says about itself, in the two ways that its `OS/2` table has for it.
fn described_kind(table: &[u8]) -> Option<Kind> {
    let panose = match (table.get(32)?, table.get(33)?) {
        (2, 11..=15) => Some(Kind::Sans),
        (2, 2..=10) | (3..=5, _) => Some(Kind::Other),
        _ => None,
    };
    let class = || match table.get(30)? {
        8 => Some(Kind::Sans),
        1..=5 | 7 | 9 | 10 | 12 => Some(Kind::Other),
        _ => None,
    };
    panose.or_else(class)
}

/// Whether all letters have the same width. What fonts say about that is often wrong.
fn has_fixed_width(face: &Face) -> Option<bool> {
    let width = |letter| face.glyph_hor_advance(face.glyph_index(letter)?);
    let first = width('i')?;
    let others = ['W', 'a', '0', '.'].map(width);
    others.iter().all(Option::is_some).then(|| others.iter().all(|it| *it == Some(first)))
}

fn sorted(faces: impl Iterator<Item = (String, Kind)>) -> Vec<Font> {
    // By how they are read, and not with all capital letters first.
    let mut names: BTreeMap<(String, String), Kind> = BTreeMap::new();
    // Those that start with a dot are for the system only.
    for (name, kind) in faces.filter(|(name, _)| !name.starts_with('.')) {
        names.entry((name.to_lowercase(), name)).or_insert(kind);
    }
    let named = names.into_iter().map(|((_, name), kind)| Font {
        name: Some(name.into()),
        kind: Some(kind),
        unnamed: DEFAULT,
    });
    std::iter::once(Font { name: None, kind: None, unnamed: DEFAULT }).chain(named).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_each_font_once() {
        let faces = [
            ("Sans", Kind::Sans),
            ("mono", Kind::Mono),
            ("mono", Kind::Mono),
            (".Hidden", Kind::Mono),
            ("Mono B", Kind::Mono),
        ];
        let fonts = sorted(faces.into_iter().map(|(name, kind)| (name.to_owned(), kind)));
        let names = |kind| {
            let fonts = fonts.iter().filter(|font| font.is(kind));
            fonts.map(|font| font.title().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(names(Kind::Sans), ["Default", "Sans"]);
        assert_eq!(names(Kind::Mono), ["Default", "mono", "Mono B"]);
        assert_eq!(names(Kind::Other), ["Default"]);
        assert_eq!(fonts[0].clone().unnamed_as("Same as code").title(), "Same as code");
        assert_eq!(fonts[1].clone().unnamed_as("Same as code").title(), "mono");
    }

    #[test]
    fn reads_what_a_font_says() {
        let table = |class: u8, family: u8, style: u8| {
            let mut table = vec![0; 42];
            (table[30], table[32], table[33]) = (class, family, style);
            table
        };
        assert_eq!(described_kind(&table(0, 2, 11)), Some(Kind::Sans));
        assert_eq!(described_kind(&table(8, 2, 4)), Some(Kind::Other));
        assert_eq!(described_kind(&table(8, 2, 0)), Some(Kind::Sans));
        assert_eq!(described_kind(&table(10, 3, 0)), Some(Kind::Other));
        assert_eq!(described_kind(&table(0, 0, 0)), None);
        assert_eq!(described_kind(&[]), None);
    }

    #[test]
    #[ignore = "prints the fonts of this computer"]
    #[expect(clippy::print_stdout, reason = "somebody runs it to read what it prints")]
    fn show_installed() {
        let start = std::time::Instant::now();
        let fonts = installed();
        println!("{} fonts in {:?}", fonts.len(), start.elapsed());
        for kind in [Kind::Sans, Kind::Mono, Kind::Other] {
            let names: Vec<_> = fonts.iter().skip(1).filter(|it| it.is(kind)).map(Font::title).collect();
            println!("{} {kind:?}: {}", names.len(), names.join(", "));
        }
    }
}
