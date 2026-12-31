//! Makes the picture of a diagram or a formula from its source, with the libraries for both. All of it can take long or
//! panic for a hostile source, so only the thread of [`super::worker`] calls it.

use super::fonts::Fonts;
use crate::theme::Theme;
use anyhow::{Context, Result, ensure};
use gpui::{Hsla, RenderImage, Rgba, SharedString};
use image::{Frame, RgbaImage};
use merman::{
    OperationControl, Renderer,
    theme::{Appearance, ThemeCompiler, ThemeSelection},
};
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_svg::{SvgOptions, render_to_svg};
use ratex_types::{color::Color, display_item::DisplayItem, math_style::MathStyle};
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg::{self, ImageHrefResolver, Tree},
};
use std::{sync::Arc, time::Duration};

/// How much text a source has at most. A larger diagram can't be read, and a larger formula is none.
const MAX_DIAGRAM: usize = 20_000;
const MAX_FORMULA: usize = 4_000;

/// How long the library for diagrams works at most. It stops by itself then.
pub const MAX_TIME: Duration = Duration::from_millis(1500);

/// How large what the libraries make is at most, in bytes.
const MAX_SVG: usize = 4 << 20;

/// How many times the size of the text a side of a drawing has at most.
const MAX_SIDE: f32 = 1500.;

/// How many pixels a picture has at most, and one side of it. Graphics cards take no longer ones.
const MAX_PIXELS: f32 = 12e6;
const MAX_PIXEL_SIDE: f32 = 8192.;

/// The size of the text in a diagram, in the unit of its library.
const TEXT_SIZE: f32 = 14.;

/// The size of a formula beside that of the text around it. Its letters are smaller than others, so KaTeX does it too.
const FORMULA_SIZE: f32 = 1.21;

/// The space around a formula, for what stands out of its box.
const PADDING: f32 = 0.08;

/// How many units of its picture a formula has for the size of the text, since its library rounds them.
const FORMULA_UNITS: f32 = 100.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Diagram,
    /// A formula on a line of its own.
    Formula,
    /// One between words.
    Inline,
}

/// The colors and letters of a drawing.
#[derive(Clone, PartialEq)]
pub enum Look {
    Diagram { theme: Box<Theme>, font: SharedString },
    Formula(Hsla),
}

/// The sides of a drawing, and how far its baseline is below its top. They are in sizes of the text, so that it grows
/// with it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
}

/// A drawing that can be made in any number of pixels.
#[derive(Clone)]
pub struct Shape {
    tree: Arc<Tree>,
    pub size: Size,
}

impl Shape {
    pub fn new(kind: Kind, source: &str, look: &Look, fonts: &mut Fonts) -> Result<Self> {
        let (svg, options, size) = match look {
            Look::Diagram { theme, font } => {
                ensure!(source.len() <= MAX_DIAGRAM, "too long");
                fonts.choose(font, source)?;
                (diagram(source, **theme, fonts)?, fonts.options(), None)
            }
            Look::Formula(color) => {
                ensure!(source.len() <= MAX_FORMULA, "too long");
                let (svg, size) = formula(source, kind, *color)?;
                (svg, usvg::Options::default(), Some(size))
            }
        };
        ensure!(svg.len() <= MAX_SVG, "too much to draw");
        // Nothing is read from the disk or the web, whatever the source names.
        let image_href_resolver = ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        };
        let tree = Tree::from_str(&svg, &usvg::Options { image_href_resolver, ..options })?;
        let side = |side: f32| side / TEXT_SIZE;
        let own = Size { width: side(tree.size().width()), height: side(tree.size().height()), baseline: 0. };
        let size = size.unwrap_or(own);
        ensure!(size.width.max(size.height) <= MAX_SIDE, "too large");
        Ok(Self { tree: Arc::new(tree), size })
    }

    /// Draws it that many pixels wide, or as many as a picture may have.
    pub fn picture(&self, width: f32) -> Result<Arc<RenderImage>> {
        let size = self.tree.size();
        let most = (MAX_PIXELS / (size.width() * size.height())).sqrt();
        let most = most.min(MAX_PIXEL_SIDE / size.width().max(size.height()));
        let scale = (width / size.width()).min(most);
        ensure!(scale.is_finite() && scale > 0., "no size");
        let pixels = |side: f32| (side * scale).round().max(1.);
        let (width, height) = (pixels(size.width()), pixels(size.height()));
        let mut pixmap = Pixmap::new(width as u32, height as u32).context("too large")?;
        let whole = Transform::from_scale(width / size.width(), height / size.height());
        resvg::render(&self.tree, whole, &mut pixmap.as_mut());
        // GPUI wants blue first, and colors that aren't darker where they let something through.
        let pixels = pixmap.pixels().iter().flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.blue(), color.green(), color.red(), color.alpha()]
        });
        let pixels = RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixels.collect());
        Ok(Arc::new(RenderImage::new([Frame::new(pixels.context("no picture")?)])))
    }
}

fn diagram(source: &str, theme: Theme, fonts: &Fonts) -> Result<String> {
    let appearance = if theme.is_dark { Appearance::Dark } else { Appearance::Light };
    let compiled = ThemeCompiler::new().compile_json(&colors(theme, fonts.family()), Some(appearance))?;
    let widths = fonts.widths();
    let source = with_readable_text(source);
    let renderer = Renderer::builder()
        .with_native_theme(ThemeSelection::compiled(compiled))
        .with_line_width_measurer(move |text, style| {
            let is_strong = style.font_weight.as_deref().is_some_and(is_strong);
            Some(widths.of(text, is_strong) * style.font_size)
        })
        .build()?;
    let control = OperationControl::new().with_deadline(MAX_TIME);
    Ok(renderer.render_svg_with(&source, renderer.default_svg_request(), control)?.svg().to_owned())
}

/// Gives the boxes that the source paints a color for their text, since the source only knows one mode.
fn with_readable_text(source: &str) -> String {
    let line = |line: &str| {
        let words = line.trim();
        if !["style ", "classDef ", "linkStyle "].iter().any(|word| words.starts_with(word)) {
            return line.to_owned();
        }
        // Mermaid takes a `;` at the end, but `#f96;` is a letter for its library here.
        let words = words.trim_end_matches(';');
        let has_text = words.contains(",color:") || words.contains(" color:");
        let fill = words.split_once("fill:").filter(|_| !has_text && !words.starts_with("linkStyle"));
        let text = match fill.and_then(|(_, fill)| is_light(fill.trim_start())) {
            Some(true) => ",color:black",
            Some(false) => ",color:white",
            None => "",
        };
        format!("{words}{text}\n")
    };
    source.split_inclusive('\n').map(line).collect()
}

/// Whether dark text is easier to read on a color such as `#f96`, at the start of a text.
fn is_light(color: &str) -> Option<bool> {
    let digits = color.strip_prefix('#')?;
    let digits = &digits[..digits.find(|it: char| !it.is_ascii_hexdigit()).unwrap_or(digits.len())];
    let part = |index: usize| match digits.len() {
        3 | 4 => u8::from_str_radix(&digits[index..=index], 16).ok().map(|it| it * 17),
        6 | 8 => u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16).ok(),
        _ => None,
    };
    let light = |part: u8| (f32::from(part) / 255.).powf(2.2);
    Some(0.2126 * light(part(0)?) + 0.7152 * light(part(1)?) + 0.0722 * light(part(2)?) > 0.18)
}

/// Whether a weight in a style sheet is a thick one.
fn is_strong(weight: &str) -> bool {
    weight.starts_with("bold") || weight.parse::<f32>().is_ok_and(|it| it >= 600.)
}

/// The colors of the app, as the library for diagrams reads them.
fn colors(theme: Theme, family: &str) -> Vec<u8> {
    let hex = |color: Hsla| {
        let color = Rgba::from(color);
        let byte = |part: f32| (part.clamp(0., 1.) * 255.).round() as u8;
        format!("#{:02x}{:02x}{:02x}", byte(color.r), byte(color.g), byte(color.b))
    };
    // Areas are light enough, or dark enough, for the text on them.
    let area =
        |color: Hsla| hex(theme.background.blend(color.opacity(if theme.is_dark { 0.3 } else { 0.22 })));
    let areas =
        [theme.accent, theme.success, theme.highlight, theme.code, theme.error, theme.muted].map(area);
    let line = theme.background.blend(theme.muted.opacity(0.6));
    let json = serde_json::json!({
        "schema_version": 2,
        "typography": {
            "sans": [family, "sans-serif"], "mono": [family, "monospace"], "serif": [family, "serif"],
            "base_size_px": TEXT_SIZE, "title_weight": 600, "label_weight": 400,
        },
        "form": {
            "radius": 6, "container_radius": 6, "stroke_width": 1, "connector_width": 1.5,
            "edge_style": "curved", "marker_style": "filled",
            "chart": {"gridlines": true, "pie_gap_px": 1.5},
        },
        "appearances": {(if theme.is_dark { "dark" } else { "light" }): {
            "seed": {
                "canvas": hex(theme.background), "surface": hex(theme.raised), "ink": hex(theme.text),
                "accent": hex(theme.accent), "callout": hex(theme.panel), "success": hex(theme.success),
                "warn": hex(theme.warning), "danger": hex(theme.error), "info": hex(theme.accent),
            },
            "roles": {
                "surface.container": hex(theme.panel), "stroke.border": hex(line),
                "stroke.connector": hex(theme.muted), "text.muted": hex(theme.muted),
            },
            "data": {"fill": areas, "fill_ink": hex(theme.text)},
        }},
    });
    json.to_string().into_bytes()
}

fn formula(source: &str, kind: Kind, color: Hsla) -> Result<(String, Size)> {
    let nodes = ratex_parser::parse(source).map_err(|error| anyhow::anyhow!("{error}"))?;
    let color = Rgba::from(color);
    let color = Color { r: color.r, g: color.g, b: color.b, a: color.a };
    let style = if kind == Kind::Inline { MathStyle::Text } else { MathStyle::Display };
    let options = LayoutOptions { style, color, ..LayoutOptions::default() };
    let root = layout(&nodes, &options);
    validate_layout(&root).map_err(anyhow::Error::msg)?;
    let list = to_display_list(&root);
    ensure!(list.width > 0. && list.height + list.depth > 0., "nothing to see");
    let side = |side: f64| side as f32 * FORMULA_SIZE + 2. * PADDING;
    let size = Size {
        width: side(list.width),
        height: side(list.height + list.depth),
        baseline: side(list.height) - PADDING,
    };
    ensure!(size.width.max(size.height) <= MAX_SIDE, "too large");
    // The library would look for a font on the disk for these.
    let is_known =
        |item: &DisplayItem| !matches!(item, DisplayItem::GlyphPath { font, .. } if is_foreign(font));
    ensure!(list.items.iter().all(is_known), "a letter that no formula has");
    let options = SvgOptions {
        font_size: (FORMULA_SIZE * FORMULA_UNITS).into(),
        padding: (PADDING * FORMULA_UNITS).into(),
        stroke_width: (FORMULA_SIZE * FORMULA_UNITS * 0.0375).into(),
        embed_glyphs: true,
        ..SvgOptions::default()
    };
    Ok((render_to_svg(&list, &options), size))
}

fn is_foreign(font: &str) -> bool {
    ["CJK", "Cjk", "Emoji"].iter().any(|name| font.contains(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{random, theme::Palette};
    use proptest::prelude::*;
    use std::time::Instant;

    fn look(kind: Kind, is_dark: bool) -> Look {
        let theme = Palette::Ink.theme(is_dark);
        match kind {
            Kind::Diagram => Look::Diagram { theme: Box::new(theme), font: "No font has this name".into() },
            _ => Look::Formula(theme.text),
        }
    }

    fn draw(kind: Kind, source: &str) -> Result<Shape> {
        Shape::new(kind, source, &look(kind, true), &mut Fonts::default())
    }

    #[test]
    fn draws_each_kind_of_diagram() {
        let sources = [
            "flowchart TD\n A[Start] --> B{Is it?}\n B -->|Yes| C[(Store)]\n style C fill:#f96",
            "sequenceDiagram\n User->>Hermes: Hi\n Hermes-->>User: Hello",
            "gantt\n title Move\n dateFormat YYYY-MM-DD\n section A\n Pack :a, 2026-03-02, 5d\n Van :after a, 2d",
            "pie title Time\n \"Read\" : 40\n \"Write\" : 60",
            "classDiagram\n Animal <|-- Dog\n Animal : +String name",
            "stateDiagram-v2\n [*] --> Idle\n Idle --> [*]",
            "mindmap\n root((Garden))\n  Roses\n  Beans",
            "erDiagram\n A ||--o{ B : has",
            "gitGraph\n commit\n branch dev\n commit",
            "timeline\n 2020 : One",
            "journey\n section Work\n  Tea: 5: Me",
            "quadrantChart\n A: [0.3, 0.6]",
            // These need more than the small part of the library.
            "graph LR;\n A & B --> C;\n C --> C\n C --> D{{Hex}}\n D --o E[/Par/]\n E <--> F[[Sub]]\n linkStyle 0 stroke:#f00;",
            "sequenceDiagram\n autonumber\n A->>A: self\n rect aliceblue\n A->>B: Hi\n end",
            "---\ntitle: Mine\n---\nflowchart TD\n A[\"One<br/>two\"] --> B",
        ];
        for source in sources {
            let shape = draw(Kind::Diagram, source).unwrap_or_else(|error| panic!("{source}: {error:#}"));
            assert!(shape.size.width > 1. && shape.size.height > 1., "{source}: {:?}", shape.size);
            let image = shape.picture(100.).unwrap();
            assert_eq!(image.size(0).width.0, 100);
        }
    }

    #[test]
    fn formulas_have_their_size_and_baseline() {
        let line = draw(Kind::Inline, "x").unwrap().size;
        assert!(line.width < 1. && line.baseline > 0.3 && line.baseline < 1., "{line:?}");
        let (small, large) = (draw(Kind::Inline, "\\frac{a}{b}"), draw(Kind::Formula, "\\frac{a}{b}"));
        assert!(small.unwrap().size.height < large.unwrap().size.height);
        // Its picture lets the background through, and has the color of the text.
        let image = draw(Kind::Formula, "-").unwrap().picture(60.).unwrap();
        let pixels = image.as_bytes(0).unwrap().as_chunks::<4>().0;
        let color = Rgba::from(Palette::Ink.theme(true).text);
        let color = [color.b, color.g, color.r].map(|it| (it * 255.).round() as u8);
        assert!(
            pixels.iter().any(|it| it[3] == 0) && pixels.iter().any(|it| it[..3] == color && it[3] == 255)
        );
    }

    #[test]
    fn what_cant_be_drawn_is_an_error() {
        for source in ["", "flowchart TD\n A[Start", "Hello", "pie\n \"A\" : much"] {
            assert!(draw(Kind::Diagram, source).is_err(), "{source}");
        }
        // The library would look for a font on the disk for the last ones.
        for source in
            ["", "\\frac{a}{", "\\nothing", "{", "x = 日本", "\\text{🚀}", "\\documentclass{article}"]
        {
            assert!(draw(Kind::Formula, source).is_err(), "{source}");
        }
    }

    #[test]
    fn a_hostile_source_ends_in_time() {
        let nested =
            |open: &str, close: &str, count: usize| format!("{}x{}", open.repeat(count), close.repeat(count));
        let chain = (0..700).map(|index| format!("A{index}-->A{}\n", index + 1)).collect::<String>();
        let mesh = (0..900).map(|index| format!("A{}-->A{}\n", index % 30, index % 31)).collect::<String>();
        let groups = (0..400).map(|index| format!("subgraph S{index}\n")).collect::<String>()
            + "A\n"
            + &"end\n".repeat(400);
        let deep = (0..190).map(|index| format!("{}N{index}\n", " ".repeat(index + 1))).collect::<String>();
        let diagrams = [
            format!("flowchart TD\n{chain}"),
            format!("flowchart LR\n{mesh}"),
            format!("flowchart TD\n{groups}"),
            format!("flowchart TD\nA[{}]", "W".repeat(15_000)),
            format!("mindmap\n root\n{deep}"),
            "gantt\n dateFormat YYYY-MM-DD\n A :a, 0001-01-01, 9999-12-31\n B :after a, 99999999999999d"
                .into(),
            "gantt\n dateFormat YYYY-MM-DD\n tickInterval 1millisecond\n A :a, 2000-01-01, 3000-01-01".into(),
            "pie\n \"A\" : 1e308\n \"B\" : 1e308".into(),
            "block-beta\n columns 999999999\n a:999999999 b".into(),
            "xychart-beta\n x-axis 0 --> 1e300\n bar [1e300, -1e300]".into(),
            format!("sequenceDiagram\n{}", "A->>B: x\n".repeat(1900)),
            format!("%%{{init: {}}}%%\npie\n \"A\" : 1", nested("{\"a\":", "}", 3000)),
            format!("{}\nflowchart TD\nA", "---\n".repeat(4000)),
            format!("classDiagram\n{}", nested("namespace A {\n", "}\n", 600)),
            format!("stateDiagram-v2\n{}", nested("state A {\n", "}\n", 1000)),
        ];
        let formulas = [
            nested("{", "}", 1900),
            nested("\\frac{", "}{a}", 400),
            nested("\\sqrt{", "}", 500),
            nested("\\left(", "\\right)", 250),
            nested("x^{", "}", 900),
            "\\def\\a{\\a\\a}\\a".into(),
            "\\def\\a{xxxxxxxxxx}\\def\\b{\\a\\a\\a\\a\\a\\a\\a\\a\\a\\a}\\def\\c{\\b\\b\\b\\b\\b\\b\\b\\b\\b}\\def\\d{\\c\\c\\c\\c\\c\\c\\c\\c}\\d\\d\\d\\d\\d".into(),
            "\\rule{99999999em}{99999999em}".into(),
            "\\hspace{1e30em}x".into(),
            "\\begin{matrix}".to_owned() + &"&".repeat(3900) + "\\end{matrix}",
        ];
        let diagrams = diagrams.into_iter().map(|source| (Kind::Diagram, source));
        let sources = diagrams.chain(formulas.into_iter().map(|source| (Kind::Formula, source)));
        std::thread::scope(|scope| {
            for (kind, source) in sources {
                // As much memory for its calls as the app gives it.
                let run = move || {
                    let start = Instant::now();
                    let picture = draw(kind, &source).and_then(|it| it.picture(1000.));
                    let name = source.chars().take(60).collect::<String>();
                    let took = start.elapsed();
                    assert!(took < MAX_TIME * 8, "{name}: {took:?} {}", picture.is_ok());
                };
                std::thread::Builder::new()
                    .stack_size(super::super::worker::STACK)
                    .spawn_scoped(scope, run)
                    .unwrap();
            }
        });
    }

    #[test]
    fn painted_boxes_have_readable_text() {
        let cases = [
            ("style A fill:#f96", "style A fill:#f96,color:black\n"),
            (
                " classDef x fill:#123456,stroke:#fff;\nA",
                "classDef x fill:#123456,stroke:#fff,color:white\nA",
            ),
            ("style A fill:#f96,color:#000", "style A fill:#f96,color:#000\n"),
            ("linkStyle 0 stroke:#f96;\n", "linkStyle 0 stroke:#f96\n"),
            ("A[fill:#f96]", "A[fill:#f96]"),
            ("style A fill:", "style A fill:\n"),
            ("style A fill:#é", "style A fill:#é\n"),
        ];
        cases.iter().for_each(|(source, expected)| assert_eq!(with_readable_text(source), *expected));
    }

    #[test]
    fn nothing_is_read_from_the_disk() {
        let file = format!("file://{}/assets/icon.svg", env!("CARGO_MANIFEST_DIR"));
        for path in [&file, "https://example.com/a.png", "/etc/hostname"] {
            let source =
                format!("flowchart TD\n A@{{ img: \"{path}\", w: 60, h: 60 }}\n B[\"<img src='{path}'/>\"]");
            if let Ok(shape) = draw(Kind::Diagram, &source) {
                assert!(!has_image(shape.tree.root()), "{path}");
            }
        }
    }

    fn has_image(group: &usvg::Group) -> bool {
        group.children().iter().any(|node| match node {
            usvg::Node::Group(group) => has_image(group),
            usvg::Node::Image(_) => true,
            _ => false,
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(200))]

        #[test]
        fn painting_loses_only_the_ends_of_lines(text in random::text(&[
            "style A ", "classDef a ", "linkStyle 0 ", "fill:", "#f96", "#ff9966", "#", ";", ",color:red", "\n",
        ])) {
            let bare = |text: &str| random::letters(text).replace(";", "");
            let painted = with_readable_text(&text);
            let bare_text = |text: &str| bare(&text.replace(",color:black", "").replace(",color:white", ""));
            prop_assert_eq!(bare_text(&painted), bare_text(&text));
        }

        #[test]
        fn random_diagrams_dont_panic(head in 0..HEADS.len(), text in random::text(&[
            "-->", "---", "A", "B[", "]", "{", "}", "((", "))", "|x|", "subgraph ", "end", ":", "::", "->>", "<|--", "[*]", "%%", "%%{init:",
            "}%%", "style A fill:#f96", "2026-01-01", "999999999d", "after a", "\"A\" : 5", "\n  ", "\n    ", "title ", "section ",
        ])) {
            if let Ok(shape) = draw(Kind::Diagram, &format!("{}\n{text}", HEADS[head])) {
                shape.picture(50.).ok();
            }
        }

        #[test]
        fn random_formulas_dont_panic(text in random::text(&[
            "\\frac", "{", "}", "^", "_", "\\sqrt", "[3]", "\\left(", "\\right)", "\\begin{matrix}", "\\end{matrix}", "&", "\\\\",
            "\\text{", "\\color{red}", "\\sum", "\\int", "\\def\\a", "\\a", "#1", "$", "\\hspace{9em}", "\\char", "99999",
        ])) {
            for kind in [Kind::Formula, Kind::Inline] {
                if let Ok(shape) = draw(kind, &text) {
                    shape.picture(50.).ok();
                }
            }
        }
    }

    const HEADS: [&str; 9] = [
        "flowchart TD",
        "sequenceDiagram",
        "gantt\ndateFormat YYYY-MM-DD",
        "pie",
        "classDiagram",
        "stateDiagram-v2",
        "mindmap",
        "erDiagram",
        "gitGraph",
    ];

    #[test]
    #[ignore = "writes pictures of the files in the folder that IN names"]
    #[expect(clippy::print_stdout, reason = "somebody runs it to read what it prints")]
    fn draw_files() {
        let folder = std::path::PathBuf::from(std::env::var("IN").unwrap());
        let mut fonts = Fonts::default();
        let mut files = std::fs::read_dir(&folder).unwrap().map(|it| it.unwrap().path()).collect::<Vec<_>>();
        files.sort();
        for file in files.iter().filter(|it| it.extension().is_some_and(|it| it == "mmd" || it == "tex")) {
            let kind = if file.extension().unwrap() == "tex" { Kind::Formula } else { Kind::Diagram };
            let source = std::fs::read_to_string(file).unwrap();
            for is_dark in [true, false] {
                let start = Instant::now();
                let shape = Shape::new(kind, &source, &look(kind, is_dark), &mut fonts);
                let name = file.file_name().unwrap().to_string_lossy();
                let shape = match shape {
                    Ok(shape) => shape,
                    Err(error) => {
                        println!("{name}: {:?} {error:#}", start.elapsed());
                        continue;
                    }
                };
                let drawn = start.elapsed();
                let image = shape.picture(shape.size.width * 28.).unwrap();
                println!("{name}: {drawn:?} {:?} {:?} {:?}", start.elapsed(), shape.size, image.size(0));
                let mut bytes = image.as_bytes(0).unwrap().to_vec();
                bytes.as_chunks_mut::<4>().0.iter_mut().for_each(|it| it.swap(0, 2));
                let size = image.size(0);
                let picture = RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, bytes).unwrap();
                let mode = if is_dark { "dark" } else { "light" };
                picture.save(folder.join(format!("{name}-{mode}.png"))).unwrap();
            }
        }
    }
}
