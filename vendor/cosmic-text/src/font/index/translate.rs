// Not in the release, see vendor/README.md.

//! From the words and scales of fontconfig to those of `fontdb`. `tests/vendor.rs` of the app runs the tests here.

use fontdb::{Language, Stretch, Style};

/// The place of the face in its file, and the named instance of a variable font, which is 0 for the font as it is.
pub(super) fn face_and_instance(index: i32) -> (u32, u32) {
    let index = index as u32;
    (index & 0xffff, index >> 16)
}

/// Whether `fontdb` looks into files with such a name.
pub(super) fn is_read_by_fontdb(file: &[u8]) -> bool {
    const ENDINGS: [&[u8]; 8] = [b".ttf", b".ttc", b".TTF", b".TTC", b".otf", b".otc", b".OTF", b".OTC"];
    ENDINGS.iter().any(|ending| file.ends_with(ending))
}

/// The names of the family, English first.
///
/// fontconfig lists the typographic names, and then the old ones that differ, such as "Inter" and "Inter SemiBold".
/// `fontdb` has the old ones only if there are no others. Nothing tells the two apart, since a font can have more than
/// one typographic name in English. So all are there, and only the first, which the app shows, has to be the same.
pub(super) fn families<'a>(names: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<(String, Language)> {
    let mut families = Vec::new();
    for (name, language) in names {
        let known = if language == "en" { Language::English_UnitedStates } else { Language::Unknown };
        families.push((name.to_owned(), known));
    }
    if let Some(english) = families.iter().position(|it| it.1 == Language::English_UnitedStates) {
        families.swap(0, english);
    }
    families
}

/// The weight in OpenType, from 1 to 1000. fontconfig has steps of its own, with straight lines between them.
pub(super) fn weight(weight: f64) -> f32 {
    const STEPS: [(f64, f64); 12] = [
        (0., 100.),
        (40., 200.),
        (50., 300.),
        (55., 350.),
        (75., 380.),
        (80., 400.),
        (100., 500.),
        (180., 600.),
        (200., 700.),
        (205., 800.),
        (210., 900.),
        (215., 1000.),
    ];
    let next = STEPS.iter().position(|step| weight <= step.0).unwrap_or(STEPS.len() - 1).max(1);
    let ((from, low), (to, high)) = (STEPS[next - 1], STEPS[next]);
    let exact = low + (weight - from).clamp(0., to - from) * (high - low) / (to - from);
    // The way there and back isn't exact, and a limit of 700 must not become a bit less.
    ((exact * 1000.).round() / 1000.) as f32
}

/// fontconfig has percent, but rounded in its own way.
pub(super) fn stretch(width: f64) -> Stretch {
    const STEPS: [(f64, Stretch); 9] = [
        (50., Stretch::UltraCondensed),
        (63., Stretch::ExtraCondensed),
        (75., Stretch::Condensed),
        (87., Stretch::SemiCondensed),
        (100., Stretch::Normal),
        (113., Stretch::SemiExpanded),
        (125., Stretch::Expanded),
        (150., Stretch::ExtraExpanded),
        (200., Stretch::UltraExpanded),
    ];
    let distance = |step: &(f64, Stretch)| (step.0 - width).abs();
    STEPS.iter().min_by(|a, b| distance(a).total_cmp(&distance(b))).map_or(Stretch::Normal, |step| step.1)
}

pub(super) fn style(slant: i32) -> Style {
    match slant {
        ..=0 => Style::Normal,
        1..=100 => Style::Italic,
        _ => Style::Oblique,
    }
}

/// Without a value, the letters have different widths. 90 is for fonts where some are twice as wide.
pub(super) fn is_monospaced(spacing: Option<i32>) -> bool {
    spacing.is_some_and(|it| it == 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[(&str, &str)]) -> Vec<String> {
        families(names.iter().copied()).into_iter().map(|it| it.0).collect()
    }

    #[test]
    fn takes_each_real_face_once() {
        assert_eq!(face_and_instance(3), (3, 0));
        assert_eq!(face_and_instance(0x0002_0001), (1, 2));
        // The variable font itself.
        assert_eq!(face_and_instance(0x8000_0001_u32 as i32), (1, 0x8000));
        assert!(is_read_by_fontdb(b"/fonts/Inter.ttc"));
        assert!(!is_read_by_fontdb(b"/fonts/Inter.woff2"));
    }

    #[test]
    fn the_typographic_name_in_english_is_first() {
        assert_eq!(names(&[("Inter", "en"), ("Inter SemiBold", "en")]), ["Inter", "Inter SemiBold"]);
        assert_eq!(names(&[("源ノ角", "ja"), ("Source Han", "en")]), ["Source Han", "源ノ角"]);
        assert_eq!(names(&[("源ノ角", "ja"), ("明朝", "und")]), ["源ノ角", "明朝"]);
        assert!(names(&[]).is_empty());
    }

    #[test]
    fn weights_are_those_of_opentype() {
        let steps = [0., 40., 50., 80., 100., 180., 200., 205., 210., 215.];
        let named = [100., 200., 300., 400., 500., 600., 700., 800., 900., 1000.];
        assert_eq!(steps.map(weight), named);
        // Between the steps, and beyond them.
        assert_eq!(weight(45.), 250.);
        assert_eq!(weight(190.), 650.);
        assert_eq!(weight(-1.), 100.);
        assert_eq!(weight(300.), 1000.);
    }

    #[test]
    fn widths_are_the_nearest_step() {
        assert_eq!(stretch(50.), Stretch::UltraCondensed);
        assert_eq!(stretch(75.), Stretch::Condensed);
        assert_eq!(stretch(87.5), Stretch::SemiCondensed);
        assert_eq!(stretch(100.), Stretch::Normal);
        assert_eq!(stretch(112.5), Stretch::SemiExpanded);
        assert_eq!(stretch(200.), Stretch::UltraExpanded);
    }

    #[test]
    fn styles_and_spacing_are_told_apart() {
        assert_eq!([0, 100, 110].map(style), [Style::Normal, Style::Italic, Style::Oblique]);
        assert_eq!([None, Some(0), Some(90), Some(100)].map(is_monospaced), [false, false, false, true]);
    }
}
