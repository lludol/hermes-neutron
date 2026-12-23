//! Keeps the rules of `AGENTS.md` about how the app looks. If this fails, change the code and not the rule.

use std::{fs, path::Path};

/// Beginnings of names, and the only ways that they may go on outside of `theme.rs`.
const ALLOWED: [(&str, &[&str]); 5] = [
    ("rounded", &["_sm(", "_md("]),
    (".text_", &["xs(", "sm(", "xl(", "color(", "center(", "ellipsis("]),
    ("loader(", &["12.", "16."]),
    ("FontWeight::", &["SEMIBOLD", "MEDIUM"]),
    // Colors that aren't from the theme.
    ("gpui::transparent_", &["black("]),
];

/// What may only be used in one file, and what to use instead.
const ONLY_IN: [(&str, &str, &str); 10] = [
    ("rgb(", "theme.rs", "a color of `Theme`"),
    ("rgba(", "theme.rs", "a color of `Theme`"),
    ("hsla(", "theme.rs", "a color of `Theme`"),
    ("gpui::white(", "theme.rs", "a color of `Theme`"),
    ("gpui::black(", "theme.rs", "a color of `Theme`"),
    ("open_dialog(", "ask.rs", "a function of `ask`"),
    ("open_alert_dialog(", "ask.rs", "a function of `ask`"),
    ("Spinner", "theme.rs", "`loader`"),
    ("ShimmerText", "theme.rs", "`loader`"),
    ("SelectableText::new(", "theme.rs", "`selectable`"),
];

/// What is wrong with a line of a file.
fn problems(file: &str, line: &str) -> Vec<String> {
    let line = line.split("//").next().unwrap_or_default();
    let mut problems = Vec::new();
    if file != "theme.rs" {
        for (start, ways) in ALLOWED {
            for (index, _) in line.match_indices(start) {
                let rest = &line[index + start.len()..];
                if !ways.iter().any(|way| rest.starts_with(way)) {
                    problems.push(format!("`{start}` has to go on with one of {ways:?}"));
                }
            }
        }
    }
    for (name, home, instead) in ONLY_IN {
        if file != home && line.contains(name) {
            problems.push(format!("use {instead} instead of `{name}`"));
        }
    }
    problems
}

#[test]
fn the_app_keeps_to_its_style() {
    let mut paths = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut found = Vec::new();
    while let Some(path) = paths.pop() {
        if path.is_dir() {
            paths.extend(fs::read_dir(path).unwrap().map(|entry| entry.unwrap().path()));
            continue;
        }
        let file = path.file_name().unwrap().to_str().unwrap().to_owned();
        for (index, line) in fs::read_to_string(&path).unwrap().lines().enumerate() {
            let problems = problems(&file, line);
            found.extend(problems.iter().map(|problem| format!("src/{file}:{}: {problem}", index + 1)));
        }
    }
    assert!(found.is_empty(), "See `AGENTS.md`.\n{}", found.join("\n"));
}

#[test]
fn finds_what_breaks_the_style() {
    let wrong = [
        "div().rounded_lg()",
        "div().rounded(px(3.))",
        "div().text_base()",
        "div().text_size(px(13.))",
        "loader(14., color)",
        ".font_weight(FontWeight::BOLD)",
        "let color = rgb(0xff0000);",
        "window.open_dialog(cx, build)",
        "Spinner::new()",
        "SelectableText::new(id, text)",
    ];
    for line in wrong {
        assert_eq!(problems("chat.rs", line).len(), 1, "{line}");
    }
    let right = ["div().rounded_md().text_xs()", "// Not rounded_lg", "loader(12., theme.accent)"];
    assert!(right.iter().all(|line| problems("chat.rs", line).is_empty()));
}
