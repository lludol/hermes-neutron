// Not in the release, see vendor/README.md.

//! The fonts of the system from the index of fontconfig, so that no font file is opened before it is used.
//!
//! fontconfig is loaded while the app runs. Without it, or if it knows no fonts, `fontdb` scans the files as in the
//! release, and everything here says that it doesn't know.

use crate::HashMap;
use std::ffi::{c_char, c_double, c_int, c_void, CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use swash::text::Codepoint as _;
use unicode_script::{Script, UnicodeScript};

mod translate;

/// What the index knows about faces, beyond what `fontdb` has a place for.
pub(crate) struct Index {
    faces: HashMap<fontdb::ID, Known>,
    fontconfig: Fontconfig,
    /// Owns all that `Known` points to.
    config: *mut c_void,
}

struct Known {
    /// The letters of the face.
    letters: *const c_void,
    /// The weights that a variable font can have.
    weights: Option<(f32, f32)>,
}

// SAFETY: Nothing changes the fonts of a configuration after it was made, and all that is called is reading.
unsafe impl Send for Index {}
unsafe impl Sync for Index {}

impl Drop for Index {
    fn drop(&mut self) {
        // SAFETY: It came from `FcInitLoadConfigAndFonts`, and nothing uses it after this.
        unsafe { (self.fontconfig.destroy)(self.config) }
    }
}

impl Index {
    /// Adds all fonts of the system to `db`, or none if fontconfig can't tell them.
    pub(crate) fn load(db: &mut fontdb::Database) -> Option<Self> {
        let fontconfig = Fontconfig::open()?;
        // SAFETY: It takes nothing, and what it returns is checked and then owned by `index`.
        let config = unsafe { (fontconfig.load)() };
        if config.is_null() {
            return None;
        }
        let mut index = Self { faces: HashMap::default(), fontconfig, config };
        index.add_faces(db);
        (!index.faces.is_empty()).then_some(index)
    }

    /// Whether a variable font can have this weight. It is none if the index doesn't know the face.
    pub(crate) fn varies_to(&self, id: fontdb::ID, weight: f32) -> Option<bool> {
        let known = self.faces.get(&id)?;
        Some(known.weights.is_some_and(|(min, max)| (min..=max).contains(&weight)))
    }

    /// Whether the face may have what is at the start of `text`. Only if this is false, it surely has not.
    pub(crate) fn may_draw(&self, id: fontdb::ID, text: &str) -> bool {
        let Some(known) = self.faces.get(&id) else { return true };
        // SAFETY: The letters belong to `config`, which is still there.
        may_draw(text, |it| unsafe { (self.fontconfig.has_char)(known.letters, it.into()) != 0 })
    }

    fn add_faces(&mut self, db: &mut fontdb::Database) {
        const SYSTEM: c_int = 0;
        // SAFETY: The set and its patterns belong to `config`. The struct is part of the public interface.
        let patterns = unsafe {
            let set = (self.fontconfig.fonts)(self.config, SYSTEM);
            if set.is_null() || (*set).fonts.is_null() {
                return;
            }
            std::slice::from_raw_parts((*set).fonts, usize::try_from((*set).count).unwrap_or(0))
        };

        // A variable font has a pattern for the font itself, one for how it is without any change, and one for each
        // named instance, which `fontdb` doesn't have.
        let mut ids = HashMap::<(&[u8], u32), fontdb::ID>::default();
        let mut weights = Vec::new();
        for &pattern in patterns {
            let pattern = Pattern { fontconfig: &self.fontconfig, pattern };
            let Some(file) = pattern.string(c"file", 0) else { continue };
            let Some((face, 0)) = pattern.int(c"index").map(translate::face_and_instance) else { continue };
            if !translate::is_read_by_fontdb(file.to_bytes()) {
                continue;
            }
            if pattern.is_true(c"variable") {
                weights.extend(pattern.range(c"weight").map(|range| ((file.to_bytes(), face), range)));
                continue;
            }
            let Some(letters) = pattern.letters() else { continue };
            let Some(info) = pattern.face_info(file, face) else { continue };
            let id = db.push_face_info(info);
            ids.insert((file.to_bytes(), face), id);
            self.faces.insert(id, Known { letters, weights: None });
        }
        for (place, (min, max)) in weights {
            if let Some(known) = ids.get(&place).and_then(|id| self.faces.get_mut(id)) {
                known.weights = Some((translate::weight(min), translate::weight(max)));
            }
        }
    }
}

/// Whether a font can draw the first letter of `text`, with all marks on it, if `has` says which it has.
///
/// The shaper takes letters apart and puts them together if the font has only the other form.
fn may_draw(text: &str, has: impl Fn(char) -> bool) -> bool {
    let mut letters = text.chars();
    let Some(first) = letters.next() else { return true };
    let mut parts = first.decompose();
    let base = parts.next().unwrap_or(first);
    let has_first = has(first) || has_marked(base, has(base), parts, &has);
    // These have no script of their own: marks, and what joins or varies letters.
    let marks = letters.take_while(|it| UnicodeScript::script(it) == Script::Inherited);
    has_marked(first, has_first, marks, &has)
}

/// Whether a font can draw `letter` with `marks` if `has_letter` says whether it can draw it without them.
fn has_marked(
    letter: char,
    has_letter: bool,
    marks: impl Iterator<Item = char>,
    has: impl Fn(char) -> bool,
) -> bool {
    let (mut whole, mut has_all) = (Some(letter), has_letter);
    for mark in marks {
        whole = whole.and_then(|whole| char::compose(whole, mark));
        has_all &= is_invisible(mark) || has(mark) || mark.decompose().all(&has);
        has_all |= whole.is_some_and(&has);
    }
    has_all
}

/// What the shaper leaves out if a font doesn't have it.
fn is_invisible(letter: char) -> bool {
    matches!(letter, '\u{34f}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0000}'..='\u{e0fff}')
}

/// The start of `FcFontSet`.
#[repr(C)]
struct FontSet {
    count: c_int,
    _space: c_int,
    fonts: *const *const c_void,
}

/// What is used of fontconfig. It stays loaded until the app ends.
struct Fontconfig {
    load: unsafe extern "C" fn() -> *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
    fonts: unsafe extern "C" fn(*mut c_void, c_int) -> *const FontSet,
    string: unsafe extern "C" fn(*const c_void, *const c_char, c_int, *mut *const c_char) -> c_int,
    int: unsafe extern "C" fn(*const c_void, *const c_char, c_int, *mut c_int) -> c_int,
    double: unsafe extern "C" fn(*const c_void, *const c_char, c_int, *mut c_double) -> c_int,
    bool: unsafe extern "C" fn(*const c_void, *const c_char, c_int, *mut c_int) -> c_int,
    range: unsafe extern "C" fn(*const c_void, *const c_char, c_int, *mut *const c_void) -> c_int,
    range_ends: unsafe extern "C" fn(*const c_void, *mut c_double, *mut c_double) -> c_int,
    char_set: unsafe extern "C" fn(*const c_void, *const c_char, c_int, *mut *const c_void) -> c_int,
    has_char: unsafe extern "C" fn(*const c_void, u32) -> c_int,
}

impl Fontconfig {
    fn open() -> Option<Self> {
        /// Earlier ones say nothing about variable fonts.
        const OLDEST: c_int = 21300;
        // SAFETY: The types are those of fontconfig.h, and have been the same since `OLDEST`. Nothing of the library
        // is used after it was closed, since `forget` keeps it open.
        unsafe {
            let library = libloading::Library::new("libfontconfig.so.1").ok()?;
            let version = library.get::<unsafe extern "C" fn() -> c_int>(b"FcGetVersion\0").ok()?;
            if version() < OLDEST {
                return None;
            }
            let this = Self {
                load: *library.get(b"FcInitLoadConfigAndFonts\0").ok()?,
                destroy: *library.get(b"FcConfigDestroy\0").ok()?,
                fonts: *library.get(b"FcConfigGetFonts\0").ok()?,
                string: *library.get(b"FcPatternGetString\0").ok()?,
                int: *library.get(b"FcPatternGetInteger\0").ok()?,
                double: *library.get(b"FcPatternGetDouble\0").ok()?,
                bool: *library.get(b"FcPatternGetBool\0").ok()?,
                range: *library.get(b"FcPatternGetRange\0").ok()?,
                range_ends: *library.get(b"FcRangeGetDouble\0").ok()?,
                char_set: *library.get(b"FcPatternGetCharSet\0").ok()?,
                has_char: *library.get(b"FcCharSetHasChar\0").ok()?,
            };
            std::mem::forget(library);
            Some(this)
        }
    }
}

/// What fontconfig knows about a face. All that it returns belongs to the configuration.
struct Pattern<'a> {
    fontconfig: &'a Fontconfig,
    pattern: *const c_void,
}

// SAFETY of all calls: the pattern is there as long as `'a`, and a result is only read if the call says that it is set.
impl<'a> Pattern<'a> {
    fn string(&self, name: &CStr, place: c_int) -> Option<&'a CStr> {
        let mut value = std::ptr::null();
        unsafe {
            let result = (self.fontconfig.string)(self.pattern, name.as_ptr(), place, &mut value);
            (result == 0 && !value.is_null()).then(|| CStr::from_ptr(value))
        }
    }

    fn int(&self, name: &CStr) -> Option<c_int> {
        let mut value = 0;
        let result = unsafe { (self.fontconfig.int)(self.pattern, name.as_ptr(), 0, &mut value) };
        (result == 0).then_some(value)
    }

    fn double(&self, name: &CStr) -> Option<f64> {
        let mut value = 0.;
        let result = unsafe { (self.fontconfig.double)(self.pattern, name.as_ptr(), 0, &mut value) };
        (result == 0).then_some(value)
    }

    fn is_true(&self, name: &CStr) -> bool {
        let mut value = 0;
        let result = unsafe { (self.fontconfig.bool)(self.pattern, name.as_ptr(), 0, &mut value) };
        result == 0 && value == 1
    }

    fn range(&self, name: &CStr) -> Option<(f64, f64)> {
        let (mut range, mut min, mut max) = (std::ptr::null(), 0., 0.);
        let is_there = unsafe {
            (self.fontconfig.range)(self.pattern, name.as_ptr(), 0, &mut range) == 0
                && (self.fontconfig.range_ends)(range, &mut min, &mut max) != 0
        };
        is_there.then_some((min, max))
    }

    fn letters(&self) -> Option<*const c_void> {
        let mut value = std::ptr::null();
        let result = unsafe { (self.fontconfig.char_set)(self.pattern, c"charset".as_ptr(), 0, &mut value) };
        (result == 0 && !value.is_null()).then_some(value)
    }

    fn face_info(&self, file: &CStr, index: u32) -> Option<fontdb::FaceInfo> {
        let text = |name, place| self.string(name, place)?.to_str().ok();
        let names = (0..).map_while(|place| {
            // It is missing if fontconfig doesn't know the language.
            Some((text(c"family", place)?, text(c"familylang", place).unwrap_or("und")))
        });
        let families = translate::families(names);
        if families.is_empty() {
            return None;
        }
        Some(fontdb::FaceInfo {
            id: fontdb::ID::dummy(),
            source: fontdb::Source::File(PathBuf::from(OsStr::from_bytes(file.to_bytes()))),
            index,
            families,
            post_script_name: text(c"postscriptname", 0)?.to_owned(),
            style: translate::style(self.int(c"slant").unwrap_or(0)),
            weight: fontdb::Weight(translate::weight(self.double(c"weight")?).round() as u16),
            stretch: translate::stretch(self.double(c"width").unwrap_or(100.)),
            monospaced: translate::is_monospaced(self.int(c"spacing")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_a_font_may_draw() {
        let may_draw = |text: &str, font: &str| may_draw(text, |it| font.contains(it));
        assert!(may_draw("a\u{13000}", "a"));
        assert!(!may_draw("\u{13000}a", "a"));
        // One letter, or a letter and a mark.
        assert!(may_draw("é", "e\u{301}"));
        assert!(may_draw("e\u{301}", "é"));
        assert!(!may_draw("é", "e"));
        assert!(!may_draw("e\u{301}", "e"));
        // Two marks, of which one is in the letter.
        assert!(may_draw("ế", "ê\u{301}"));
        assert!(may_draw("e\u{302}\u{301}", "ế"));
        assert!(may_draw("각", "\u{1100}\u{1161}\u{11a8}"));
        // A font for text has the digit, but not the key.
        assert!(!may_draw("1\u{fe0f}\u{20e3}", "1"));
        assert!(may_draw("1\u{fe0f}\u{20e3}", "1\u{20e3}"));
        assert!(may_draw("\u{2764}\u{fe0f}", "\u{2764}"));
    }

    /// Prints each difference, sorted by what differs. What is left has to be known and harmless.
    #[test]
    #[ignore = "compares the index with a scan of all fonts of this computer"]
    fn finds_the_faces_of_a_scan() {
        use skrifa::MetadataProvider as _;
        use std::collections::{BTreeMap, BTreeSet};

        let start = std::time::Instant::now();
        let mut found = fontdb::Database::new();
        let index = Index::load(&mut found).expect("no index");
        println!("index: {} faces in {:?}", found.len(), start.elapsed());
        let start = std::time::Instant::now();
        let mut scanned = fontdb::Database::new();
        scanned.load_system_fonts();
        println!("scan: {} faces in {:?}", scanned.len(), start.elapsed());

        let by_place = |db: &fontdb::Database| {
            let place = |face: &fontdb::FaceInfo| match &face.source {
                fontdb::Source::File(path) => (path.canonicalize().unwrap(), face.index),
                _ => unreachable!(),
            };
            db.faces().map(|face| (place(face), face.clone())).collect::<BTreeMap<_, _>>()
        };
        let (new, old) = (by_place(&found), by_place(&scanned));
        let mut differences = BTreeMap::<&str, Vec<String>>::new();
        let mut differ = |what, text| differences.entry(what).or_default().push(text);
        for place in old.keys().filter(|it| !new.contains_key(it)) {
            differ("only in the scan", format!("{place:?}"));
        }
        for (place, face) in &new {
            let Some(before) = old.get(place) else {
                differ("only in the index", format!("{place:?} {:?}", face.families));
                continue;
            };
            let mut check = |what, is_same: bool, was: String, is: String| {
                if !is_same {
                    let file = place.0.file_name().unwrap();
                    differ(what, format!("{file:?} {}: {was} -> {is}", place.1));
                }
            };
            macro_rules! same {
                ($what:literal, $value:expr) => {{
                    let value = $value;
                    let (was, is) = (value(before), value(face));
                    check($what, was == is, format!("{was:?}"), format!("{is:?}"));
                }};
            }
            same!("first family", |it: &fontdb::FaceInfo| it.families[0].0.clone());
            same!("all families", |it: &fontdb::FaceInfo| it
                .families
                .iter()
                .map(|it| it.0.clone())
                .collect::<BTreeSet<_>>());
            same!("PostScript name", |it: &fontdb::FaceInfo| it.post_script_name.clone());
            same!("weight", |it: &fontdb::FaceInfo| it.weight);
            same!("width", |it: &fontdb::FaceInfo| it.stretch);
            same!("style", |it: &fontdb::FaceInfo| it.style);
            same!("monospaced", |it: &fontdb::FaceInfo| it.monospaced);

            found.with_face_data(face.id, |data, place| {
                let font = skrifa::FontRef::from_index(data, place).unwrap();
                let axis = font.axes().get_by_tag(skrifa::Tag::new(b"wght"));
                let can = |weight: f32| {
                    axis.as_ref().is_some_and(|it| (it.min_value()..=it.max_value()).contains(&weight))
                };
                let weights = || (1..=9).map(|it| it as f32 * 100.);
                let was = weights().map(can).collect::<Vec<_>>();
                let is = weights().map(|it| index.varies_to(face.id, it).unwrap()).collect::<Vec<_>>();
                check("weights of a variable font", was == is, format!("{was:?}"), format!("{is:?}"));
                let missed = font
                    .charmap()
                    .mappings()
                    .filter(|(letter, glyph)| *letter >= 0x20 && glyph.to_u32() != 0)
                    .filter_map(|(letter, _)| char::from_u32(letter))
                    .filter(|it| !index.may_draw(face.id, it.encode_utf8(&mut [0; 4])))
                    .map(|it| it as u32)
                    .collect::<Vec<_>>();
                check(
                    "letters that the index misses",
                    missed.is_empty(),
                    String::new(),
                    format!("{missed:x?}"),
                );
            });
        }
        // Which faces each name stands for.
        let named = |db: &BTreeMap<_, fontdb::FaceInfo>| {
            let mut names = BTreeMap::<String, BTreeSet<_>>::new();
            for (place, face) in db {
                for (name, _) in &face.families {
                    names.entry(name.clone()).or_default().insert(format!("{place:?}"));
                }
            }
            names
        };
        let (was, is) = (named(&old), named(&new));
        for (name, faces) in &was {
            match is.get(name) {
                Some(found) if found == faces => {}
                Some(found) if found.is_superset(faces) => {
                    let more = found.difference(faces).collect::<Vec<_>>();
                    differ("name with more faces", format!("{name}: {} and {more:?}", faces.len()));
                }
                _ => differ("name that is gone or lost faces", name.clone()),
            }
        }
        for name in is.keys().filter(|it| !was.contains_key(*it)) {
            differ("new name", name.clone());
        }
        // Which face stands for each family, weight, width and style.
        let families =
            old.values().flat_map(|it| it.families.iter().map(|it| it.0.clone())).collect::<BTreeSet<_>>();
        println!("{} families", families.len());
        let mut asked = 0;
        for family in &families {
            for style in [fontdb::Style::Normal, fontdb::Style::Italic, fontdb::Style::Oblique] {
                for weight in (1..=9).map(|it| fontdb::Weight(it * 100)) {
                    let families = &[fontdb::Family::Name(family)];
                    let query = fontdb::Query { families, weight, style, ..Default::default() };
                    let answer = |db: &fontdb::Database| {
                        let face = db.face(db.query(&query)?)?;
                        Some(format!("{:?} {}", face.source, face.index))
                    };
                    let (was, is) = (answer(&scanned), answer(&found));
                    asked += 1;
                    if was != is {
                        differ(
                            "answer to a query",
                            format!("{family} {weight:?} {style:?}: {was:?} -> {is:?}"),
                        );
                    }
                }
            }
        }
        println!("{asked} queries");
        for (what, faces) in differences {
            println!("\n{}: {what}", faces.len());
            faces.iter().for_each(|it| println!("    {it}"));
        }
    }

    /// The index leaves out fonts, and must not leave out one that has the letter.
    #[test]
    #[ignore = "asks each font of this computer for letters of all scripts"]
    fn finds_the_same_font_for_each_letter() {
        use crate::{Attrs, AttrsList, Family, FontSystem, ShapeLine, Shaping, Weight};

        let mut samples = std::collections::BTreeMap::<&str, Vec<char>>::new();
        for letter in ('\u{a0}'..='\u{3ffff}').filter(|it| UnicodeScript::script(it) != Script::Unknown) {
            samples.entry(UnicodeScript::script(&letter).short_name()).or_default().push(letter);
        }
        let mut words = Vec::new();
        for letters in samples.values() {
            words.extend([0, letters.len() / 2, letters.len() - 1].map(|it| letters[it].to_string()));
        }
        let marked = [
            "e\u{301}",
            "ế",
            "x\u{304}\u{301}",
            "1\u{fe0f}\u{20e3}",
            "\u{2764}\u{fe0f}",
            "👩\u{200d}💻",
            "🇵🇹",
        ];
        words.extend(marked.map(str::to_owned));
        words.extend(["a𓀀b你", "각", "க\u{bcd}ஷ", "ที่นี่", "คำ", "क\u{94d}ष", "\u{e123}"].map(str::to_owned));
        println!("{} words", words.len());

        let draw = |has_index: bool| {
            let mut fonts = FontSystem::new();
            if !has_index {
                fonts.index = None;
            }
            let mut longest = std::time::Duration::ZERO;
            let start = std::time::Instant::now();
            let mut drawn = Vec::new();
            for weight in [Weight::NORMAL, Weight::SEMIBOLD] {
                let attrs = Attrs::new().family(Family::Name("Noto Sans")).weight(weight);
                for word in &words {
                    let start = std::time::Instant::now();
                    let line =
                        ShapeLine::new(&mut fonts, word, &AttrsList::new(&attrs), Shaping::Advanced, 4);
                    longest = longest.max(start.elapsed());
                    let glyphs = line.spans.iter().flat_map(|it| &it.words).flat_map(|it| &it.glyphs);
                    let glyphs = glyphs.map(|it| {
                        let font = &fonts.db().face(it.font_id).unwrap().post_script_name;
                        format!("{font} {}", it.glyph_id)
                    });
                    drawn.push(format!("{word} {weight:?} {:?}", glyphs.collect::<Vec<_>>()));
                }
            }
            println!("index: {has_index}, all in {:?}, the slowest in {longest:?}", start.elapsed());
            drawn
        };
        let (with, without) = (draw(true), draw(false));
        let missing = with.iter().filter(|it| it.contains(" 0\"")).count();
        println!("{missing} of {} aren't in any font", with.len());
        let differ = with.iter().zip(&without).filter(|(a, b)| a != b).collect::<Vec<_>>();
        println!("{} differ", differ.len());
        differ.iter().for_each(|it| println!("{it:?}"));
        assert!(differ.is_empty());
    }
}
