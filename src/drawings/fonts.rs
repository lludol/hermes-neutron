//! The fonts for the words in a diagram: the one of the user, and others for the letters that it doesn't have.

use crate::fonts::all_faces;
use anyhow::{Context, Result};
use resvg::usvg::{self, FontResolver};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};
use ttf_parser::Face;

/// What stands in for a font that isn't there, or that only the system knows by its name.
const OTHERS: [&str; 10] = [
    "IBM Plex Sans",
    "Segoe UI",
    "Helvetica Neue",
    "Helvetica",
    "Arial",
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
    "Cantarell",
    "Ubuntu",
];

/// How many different letters of a diagram get a font at most, if the main one doesn't have them.
const MAX_FOREIGN: usize = 400;

/// How wide a letter without a font counts, in sizes of the text.
const UNKNOWN: f64 = 1.;

/// Reading them takes some milliseconds, so they stay.
#[derive(Default)]
pub struct Fonts {
    /// All fonts of this computer, once one was needed.
    all: Option<fontdb::Database>,
    asked: String,
    family: String,
    /// The few that the diagrams need, the main one first.
    chosen: Arc<usvg::fontdb::Database>,
    files: HashSet<PathBuf>,
    /// Letters that were looked for already.
    known: HashSet<char>,
    widths: Arc<Widths>,
}

impl Fonts {
    /// Gets ready for the letters of a text.
    pub fn choose(&mut self, font: &str, text: &str) -> Result<()> {
        if self.asked != font || self.family.is_empty() {
            let all = self.all.take();
            *self = Self { all, asked: font.to_owned(), ..Self::default() };
            self.start(font)?;
        }
        let mut foreign =
            text.chars().filter(|it| !self.known.contains(it) && !it.is_control()).collect::<Vec<_>>();
        foreign.sort_unstable();
        foreign.dedup();
        self.known.extend(&foreign);
        foreign.retain(|letter| !self.widths.has(*letter));
        foreign.truncate(MAX_FOREIGN);
        if !foreign.is_empty() {
            let all = self.all.get_or_insert_with(all_faces);
            for file in files_with(&foreign, all) {
                self.add(file);
            }
            self.widths = Arc::new(Widths::new(&self.chosen, &self.family));
        }
        Ok(())
    }

    fn start(&mut self, font: &str) -> Result<()> {
        let all = self.all.get_or_insert_with(all_faces);
        let named = |name: &str| {
            all.faces().any(|face| face.families.iter().any(|it| it.0 == name)).then(|| name.to_owned())
        };
        let any = || {
            let mut names = all.faces().filter_map(|face| Some(&face.families.first()?.0));
            names.find(|name| name.contains("Sans") && !name.starts_with('.')).cloned()
        };
        let family = named(font).or_else(|| OTHERS.iter().find_map(|it| named(it))).or_else(any);
        let family = family.context("no font")?;
        let faces = all.faces().filter(|face| {
            let is_usual = face.style == fontdb::Style::Normal && face.stretch == fontdb::Stretch::Normal;
            is_usual && face.families.iter().any(|it| it.0 == family)
        });
        let files = faces.filter_map(|face| file_of(&face.source)).collect::<Vec<_>>();
        files.into_iter().for_each(|file| self.add(file));
        self.widths = Arc::new(Widths::new(&self.chosen, &family));
        self.family = family;
        Ok(())
    }

    fn add(&mut self, file: PathBuf) {
        if self.files.insert(file.clone()) {
            // One that can't be read has no letters, and another one is taken for them.
            Arc::make_mut(&mut self.chosen).load_font_file(file).ok();
        }
    }

    pub fn family(&self) -> &str {
        &self.family
    }

    pub fn widths(&self) -> Arc<Widths> {
        self.widths.clone()
    }

    pub fn options(&self) -> usvg::Options<'static> {
        usvg::Options {
            fontdb: self.chosen.clone(),
            font_family: self.family.clone(),
            font_resolver: FontResolver::default(),
            ..usvg::Options::default()
        }
    }
}

fn file_of(source: &fontdb::Source) -> Option<PathBuf> {
    match source {
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => Some(path.clone()),
        fontdb::Source::Binary(_) => None,
    }
}

/// The files with the fonts that the chat has for these letters too.
#[cfg(target_os = "linux")]
fn files_with(letters: &[char], _: &fontdb::Database) -> HashSet<PathBuf> {
    use cosmic_text::{Attrs, Buffer, FontSystem, Metrics, Shaping};
    let mut system = FontSystem::new();
    let mut buffer = Buffer::new(&mut system, Metrics::new(14., 20.));
    // On lines of their own, so that none is joined with the next.
    let text = letters.iter().flat_map(|letter| [*letter, '\n']).collect::<String>();
    buffer.set_text(&text, &Attrs::new(), Shaping::Advanced, None);
    buffer.shape_until_scroll(&mut system, false);
    let glyphs = buffer.layout_runs().flat_map(|run| run.glyphs.iter()).filter(|it| it.glyph_id != 0);
    let fonts = glyphs.map(|glyph| glyph.font_id).collect::<HashSet<_>>();
    fonts.into_iter().filter_map(|id| file_of(&system.db().face(id)?.source)).collect()
}

/// The files with the first fonts that have these letters.
#[cfg(not(target_os = "linux"))]
fn files_with(letters: &[char], all: &fontdb::Database) -> HashSet<PathBuf> {
    let mut missing = letters.to_vec();
    let mut files = HashSet::new();
    for face in all.faces().filter(|face| face.style == fontdb::Style::Normal) {
        if missing.is_empty() {
            break;
        }
        let Some(file) = file_of(&face.source) else { continue };
        let count = missing.len();
        all.with_face_data(face.id, |data, index| {
            if let Ok(face) = Face::parse(data, index) {
                missing.retain(|letter| face.glyph_index(*letter).is_none());
            }
        });
        if missing.len() < count {
            files.insert(file);
        }
    }
    files
}

/// How wide the letters of the chosen fonts are, in sizes of the text.
#[derive(Default)]
pub struct Widths {
    usual: HashMap<char, f64>,
    strong: HashMap<char, f64>,
}

impl Widths {
    fn new(fonts: &usvg::fontdb::Database, family: &str) -> Self {
        let read = |weight: u16| {
            let is_main = |face: &&usvg::fontdb::FaceInfo| face.families.iter().any(|it| it.0 == family);
            let main = fonts.faces().filter(is_main).min_by_key(|face| face.weight.0.abs_diff(weight));
            let others = fonts.faces().filter(|face| !is_main(face));
            let mut widths = HashMap::new();
            for face in main.into_iter().chain(others) {
                fonts.with_face_data(face.id, |data, index| read_widths(data, index, &mut widths));
            }
            widths
        };
        Self { usual: read(400), strong: read(600) }
    }

    fn has(&self, letter: char) -> bool {
        self.usual.contains_key(&letter)
    }

    pub fn of(&self, text: &str, is_strong: bool) -> f64 {
        let widths = if is_strong { &self.strong } else { &self.usual };
        let width = |letter: char| match letter {
            // They join or change what is before them.
            '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{300}'..='\u{36f}' => 0.,
            _ => widths.get(&letter).copied().unwrap_or(UNKNOWN),
        };
        text.chars().map(width).sum()
    }
}

/// Adds the letters that aren't there yet.
fn read_widths(data: &[u8], index: u32, widths: &mut HashMap<char, f64>) {
    let Ok(face) = Face::parse(data, index) else { return };
    let size = f64::from(face.units_per_em());
    let tables = face.tables().cmap.into_iter().flat_map(|it| it.subtables);
    for table in tables.filter(|it| it.is_unicode()) {
        table.codepoints(|code| {
            if let Some(letter) = char::from_u32(code)
                && let Some(glyph) = table.glyph_index(code)
                && let Some(width) = face.glyph_hor_advance(glyph)
            {
                widths.entry(letter).or_insert(f64::from(width) / size);
            }
        });
    }
}
