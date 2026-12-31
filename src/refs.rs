//! Finds the files that messages name. Hermes sends a file as a `MEDIA:/path` line, and a message of the
//! user names its files as `@file:path` and `@image:path`.

use crate::drawings;
use std::borrow::Cow;

/// Without a line for each of these, a stored message says that an image was there.
pub const PLACEHOLDERS: [&str; 2] = ["[image]", "[screenshot]"];

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
    /// A file on the machine of Hermes.
    File(String),
    /// An image on the web.
    Remote(String),
}

/// Splits a reply of Hermes. While it `is_open`, more text may come, so a path that isn't complete yet is
/// left out.
pub fn split_reply(text: &str, is_open: bool) -> Vec<Part> {
    if !["MEDIA:", "![", PREVIEW].iter().any(|it| text.contains(it)) {
        return vec![Part::Text(text.to_owned())];
    }
    let mut parts = Parts::default();
    let mut fence = Fence::default();
    for line in text.split_inclusive('\n') {
        if fence.covers(line) {
            parts.text(line);
        } else if let Some(part) = lone_image(line).or_else(|| preview(line)) {
            parts.0.push(part);
        } else if is_open && !line.ends_with('\n') && line.trim_start().starts_with(PREVIEW) {
            // The rest of it is still to come.
            parts.text("");
        } else {
            split_line(line, is_open && !line.ends_with('\n'), &mut parts);
        }
    }
    parts.finish()
}

/// The text of somebody who isn't on this Hermes. Nothing in it names a file that the app could show, and an
/// image is only a link.
pub fn without_files(text: &str) -> String {
    let mut fence = Fence::default();
    let line = |line: &str| if fence.covers(line) { line.to_owned() } else { without_images(line) };
    text.split_inclusive('\n').map(line).collect()
}

/// A line outside of a block of code. What is between backticks stays as it is.
fn without_images(line: &str) -> String {
    let count = line.split('`').count();
    let part = |(index, part): (usize, &str)| {
        // After the last sign without another one, it isn't code.
        if index % 2 == 1 && index + 1 < count {
            return part.to_owned();
        }
        // Another `!` before it would make an image again.
        let mut links = String::with_capacity(part.len());
        for letter in part.chars() {
            if letter == '[' {
                links.truncate(links.trim_end_matches('!').len());
            }
            links.push(letter);
        }
        links
    };
    line.split('`').enumerate().map(part).collect::<Vec<_>>().join("`")
}

/// How long a block is at least.
const MIN_BLOCK: usize = 700;

/// Splits Markdown between paragraphs, where the blocks look the same on their own as together.
pub fn split_blocks(text: &str) -> Vec<&str> {
    // These can mean something for the text in other blocks.
    let is_linked = |line: &str| line.starts_with('[') && line.contains("]:") || line.starts_with('<');
    if text.len() < 2 * MIN_BLOCK || text.lines().any(|line| is_linked(line.trim_start())) {
        return vec![text];
    }
    let mut blocks = Vec::new();
    let mut fence = Fence::default();
    let (mut start, mut end) = (0, 0);
    let (mut is_after_blank, mut is_after_title) = (false, false);
    let mut formula_end = None;
    for line in text.split_inclusive('\n') {
        let is_code = fence.0.is_some() || formula_end.is_some();
        if fence.0.is_none() {
            formula_end = drawings::formula_end(line, formula_end);
        }
        if formula_end.is_none() {
            fence.covers(line);
        }
        if line.trim().is_empty() {
            is_after_blank = !is_code;
        } else {
            let is_long = end - start >= MIN_BLOCK;
            if is_after_blank && is_long && !is_code && !is_after_title && starts_block(line) {
                blocks.push(&text[start..end]);
                start = end;
            }
            is_after_blank = false;
            is_after_title = !is_code && is_title(line);
        }
        end += line.len();
    }
    blocks.push(&text[start..]);
    blocks
}

/// Whether a line is a heading or a rule. The space around them depends on what is next to them.
fn is_title(line: &str) -> bool {
    let line = line.trim();
    let is_rule = ['-', '*', '_'].iter().any(|mark| line.len() >= 3 && line.chars().all(|it| it == *mark));
    line.starts_with('#') || is_rule
}

/// Whether a line after an empty one can't belong to what is before it, like a list.
fn starts_block(line: &str) -> bool {
    let marker = line.trim_start_matches(|it: char| it.is_ascii_digit());
    let is_numbered = marker.len() < line.len() && marker.starts_with(['.', ')']);
    let is_bullet = ["- ", "* ", "+ "].iter().any(|it| line.starts_with(it));
    !line.starts_with([' ', '\t', '>']) && !is_numbered && !is_bullet && !is_title(line)
}

/// The language and the text of each block of code that names its language. Blocks within lists and quotes
/// are left out.
pub fn code_blocks(text: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut fence = Fence::default();
    let mut current: Option<(String, Vec<&str>)> = None;
    let mut finish = |(language, lines): (String, Vec<&str>)| blocks.push((language, lines.join("\n")));
    for line in text.lines() {
        let was_open = fence.0.is_some();
        fence.covers(line);
        match (was_open, fence.0.is_some()) {
            (false, true) => {
                let language = line.trim_start_matches(['`', '~']).split_whitespace().next();
                current = language.filter(|_| line.starts_with(['`', '~'])).map(|it| (it.to_owned(), vec![]));
            }
            (true, true) => current.iter_mut().for_each(|(_, lines)| lines.push(line)),
            _ => current.take().into_iter().for_each(&mut finish),
        }
    }
    current.into_iter().for_each(finish);
    blocks
}

fn split_line(line: &str, is_open: bool, parts: &mut Parts) {
    let mut rest = line;
    while let Some(start) = find_tag(rest) {
        let (before, tag) = rest.split_at(start);
        let value = tag["MEDIA:".len()..].trim_start_matches(' ');
        // A list marker or a quote before the tag means nothing without the path.
        let lead = before.trim_matches([' ', '\t', '`', '*', '-', '"', '\'']);
        if is_open {
            return parts.text(if lead.is_empty() { "" } else { before });
        }
        let Some((path, after)) = media_path(value, lead.is_empty()) else { break };
        if !lead.is_empty() {
            parts.text(before);
        }
        parts.0.push(Part::File(path.to_owned()));
        rest = after.trim_start_matches(['`', '*', '"', '\'']);
        if rest.trim().is_empty() {
            return;
        }
    }
    parts.text(rest);
}

/// Where a tag starts that isn't the end of another word.
fn find_tag(line: &str) -> Option<usize> {
    line.match_indices("MEDIA:").map(|(index, _)| index).find(|index| {
        line[..*index].chars().next_back().is_none_or(|it| it.is_whitespace() || "`*\"'([".contains(it))
    })
}

/// The path at the start of `value`, and what comes after it.
fn media_path(value: &str, is_alone: bool) -> Option<(&str, &str)> {
    let line = value.trim_end();
    if let Some((path, after)) = quoted(line) {
        // The end of the line belongs to the text after it.
        return is_absolute(path).then_some((path, &value[line.len() - after.len()..]));
    }
    if !is_absolute(line) {
        return None;
    }
    let trim = |path: &'_ str| path.trim_end_matches(|it| ".,;:!?)]}*`\"'".contains(it)).len();
    let token = trim(line.split_whitespace().next()?);
    let whole = trim(line);
    // A path can have spaces, and then its first word has no extension.
    let is_spaced = is_alone && !has_extension(&line[..token]) && has_extension(&line[..whole]);
    let end = if is_spaced { whole } else { token };
    let (path, after) = value.split_at(end);
    is_absolute(path).then_some((path, after))
}

/// A line that is only a Markdown image.
fn lone_image(line: &str) -> Option<Part> {
    let (_, target) = line.trim().strip_prefix("![")?.split_once("](")?;
    let target = target.strip_suffix(')')?;
    if target.contains([')', ' ', '"']) {
        return None;
    }
    if target.starts_with("https://") {
        return Some(Part::Remote(target.to_owned()));
    }
    let path = target.strip_prefix("file://").unwrap_or(target);
    is_absolute(path).then(|| Part::File(path.to_owned()))
}

/// How a line starts with which Hermes shows a page of its own in the official app.
const PREVIEW: &str = "::preview{";

/// The file of such a line, which is a box here.
fn preview(line: &str) -> Option<Part> {
    let value = line.trim().strip_prefix(PREVIEW)?.strip_suffix('}')?.trim().strip_prefix("file=")?;
    let (path, after) = quoted(value)?;
    (after.is_empty() && is_absolute(path)).then(|| Part::File(path.to_owned()))
}

/// Splits a message of the user into the paths of its files and its own words.
pub fn split_message(text: &str) -> (Vec<String>, String) {
    let mut files = Vec::new();
    let mut lines: Vec<&str> = Vec::new();
    let mut fence = Fence::default();
    let mut is_after_file = false;
    for line in text.lines() {
        // A file between two messages that Hermes joined has an empty line on both sides. One is enough.
        let is_double = std::mem::take(&mut is_after_file) && line.trim().is_empty();
        if is_double && lines.last().is_none_or(|last| last.trim().is_empty()) {
            continue;
        }
        if fence.covers(line) {
            lines.push(line);
            continue;
        }
        let mut rest = line.trim();
        let count = files.len();
        if let Some(path) = rest.strip_prefix("[Image attached at: ").and_then(|it| it.strip_suffix(']')) {
            files.push(path.to_owned());
            is_after_file = true;
            continue;
        }
        while let Some((path, after)) = reference(rest) {
            files.push(path.to_owned());
            rest = after.trim_start();
        }
        if files.len() == count {
            lines.push(line);
        } else if !rest.is_empty() {
            lines.push(rest);
        } else {
            is_after_file = true;
        }
    }
    if files.iter().any(|path| is_image(path)) {
        lines.retain(|line| !PLACEHOLDERS.contains(&line.trim()));
    }
    (files, lines.join("\n").trim().to_owned())
}

/// A file that Hermes already has, as a message names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    pub path: String,
    /// Hermes sees it, and doesn't only know where it is.
    pub is_seen: bool,
}

impl Kept {
    /// How a message to Hermes names it.
    pub fn reference(&self) -> String {
        path_reference(false, &self.path).unwrap_or_else(|| file_reference(&self.path))
    }

    /// How a message that is shown names it.
    pub fn shown(&self) -> String {
        if self.is_seen { image_reference(&self.path) } else { file_reference(&self.path) }
    }
}

/// Splits a stored message of the user into its files and its own words, to send them again.
pub fn split_kept(text: &str) -> (Vec<Kept>, String) {
    const LEADS: [&str; 5] = ["[Image attached at: ", "@image:", "@image:`", "@image:\"", "@image:'"];
    let (files, words) = split_message(text);
    let kept = files.into_iter().map(|path| {
        let is_seen = LEADS.iter().any(|lead| text.contains(&format!("{lead}{path}")));
        Kept { path, is_seen }
    });
    (kept.collect(), words)
}

/// The path of a reference at the start of `text`, and what comes after it.
fn reference(text: &str) -> Option<(&str, &str)> {
    let value = text.strip_prefix("@file:").or_else(|| text.strip_prefix("@image:"))?;
    let end = value.find(char::is_whitespace).unwrap_or(value.len());
    quoted(value).or(Some(value.split_at(end))).filter(|(path, _)| !path.is_empty())
}

/// Names an image in a message, as `split_message` reads it.
pub fn image_reference(path: &str) -> String {
    let quote = quote_for(path).unwrap_or('`');
    format!("@image:{quote}{path}{quote}")
}

/// Names another file in a message, as `split_message` reads it.
pub fn file_reference(path: &str) -> String {
    let quote = quote_for(path).unwrap_or('`');
    format!("@file:{quote}{path}{quote}")
}

/// The first sign that can stand around a path, since the path doesn't have it.
fn quote_for(path: &str) -> Option<char> {
    ['`', '"', '\''].into_iter().find(|quote| !path.contains(*quote))
}

/// A file or folder, as Hermes reads it anywhere in a message: `parse_context_references` in
/// `agent/context_references.py`. `None` if no way of writing it would be read as this path.
pub fn path_reference(is_folder: bool, path: &str) -> Option<String> {
    let kind = if is_folder { "folder" } else { "file" };
    // What would end a bare path, be taken off its end, or be read as the lines that are meant.
    let ends_in_lines = || {
        let is_number = |it: &str| !it.is_empty() && it.bytes().all(|it| it.is_ascii_digit());
        let lines = path.rsplit_once(':').map(|(_, lines)| lines.split_once('-').unwrap_or((lines, "0")));
        lines.is_some_and(|(first, last)| is_number(first) && is_number(last))
    };
    let is_bare = !path.contains(|it: char| it.is_whitespace() || "()[]{}<>\"'`".contains(it))
        && !path.ends_with([',', '.', ';', '!', '?'])
        && !ends_in_lines();
    if path.is_empty() || path.contains(['\n', '\r']) {
        None
    } else if is_bare {
        Some(format!("@{kind}:{path}"))
    } else {
        let quote = quote_for(path)?;
        Some(format!("@{kind}:{quote}{path}{quote}"))
    }
}

/// Whether Hermes reads a file or folder from somewhere in a text, also in the middle of a line.
pub fn names_files(text: &str) -> bool {
    has_reference(text, &["file:", "folder:"])
}

fn has_reference(text: &str, kinds: &[&str]) -> bool {
    text.match_indices('@').any(|(index, _)| {
        let is_within = |it: char| it.is_alphanumeric() || it == '_' || it == '/';
        let rest = &text[index + 1..];
        let is_it = |kind: &&str| {
            let value = rest.strip_prefix(*kind);
            value.is_some_and(|it| !kind.ends_with(':') || it.starts_with(|it: char| !it.is_whitespace()))
        };
        !text[..index].ends_with(is_within) && kinds.iter().any(is_it)
    })
}

/// A stored message without what Hermes adds to one that names files or folders: what is in them, and what it
/// couldn't read. The model needs that, and the user didn't write it.
pub fn authored(text: &str) -> Cow<'_, str> {
    const WARNINGS: &str = "\n\n--- Context Warnings ---\n- ";
    const ATTACHED: &str = "\n\n--- Attached Context ---\n\n";
    const KINDS: [&str; 6] = ["file:", "folder:", "git:", "url:", "diff", "staged"];
    let is_block =
        |it: &str| ["📄 ", "📁 ", "🧾 ", "🌐 ", "📌 ", "📎 "].iter().any(|mark| it.starts_with(mark));
    let attached = text.match_indices(ATTACHED).find(|(index, _)| is_block(&text[index + ATTACHED.len()..]));
    let starts = [text.find(WARNINGS), attached.map(|(index, _)| index)];
    let start = starts.into_iter().flatten().min().filter(|start| has_reference(&text[..*start], &KINDS));
    let Some(start) = start else { return Cow::Borrowed(text) };
    // The names of pictures can come after all of it.
    let is_picture = |line: &&str| {
        let line = line.trim();
        let is_name = line.starts_with("@image:") || line.starts_with("[Image attached");
        line.is_empty() || is_name || PLACEHOLDERS.contains(&line)
    };
    let mut pictures: Vec<_> = text[start..].lines().rev().take_while(is_picture).collect();
    pictures.reverse();
    match pictures.iter().all(|line| line.trim().is_empty()) {
        true => Cow::Borrowed(&text[..start]),
        false => Cow::Owned(format!("{}\n{}", &text[..start], pictures.join("\n"))),
    }
}

/// The start of a message as the lists of Hermes have it, on one line and cut off, without what Hermes added.
pub fn authored_preview(text: &str) -> &str {
    // The heading can be cut off too.
    let is_heading = |rest: &str| {
        let headings = ["Attached Context ---", "Context Warnings ---"];
        headings.iter().any(|it| rest.starts_with(it) || it.starts_with(rest))
    };
    let mut marks = text.match_indices(" --- ").map(|(index, _)| index);
    match marks.find(|index| is_heading(text[index + 5..].trim_end_matches("..."))) {
        Some(start) if has_reference(&text[..start], &["file:", "folder:"]) => text[..start].trim_end(),
        _ => text,
    }
}

/// A message on one line, with the names of its files first.
pub fn summary(text: &str) -> String {
    let (files, text) = split_message(text);
    let names = files.iter().map(|path| name(path).to_owned());
    let words = text.split_whitespace().map(str::to_owned);
    names.chain(words).collect::<Vec<_>>().join(" ")
}

/// A whole message, with the names of its files on the first line.
pub fn readable(text: &str) -> String {
    let (files, text) = split_message(text);
    let names = files.iter().map(|path| name(path)).collect::<Vec<_>>().join(", ");
    [names.as_str(), text.trim()].into_iter().filter(|it| !it.is_empty()).collect::<Vec<_>>().join("\n")
}

pub fn name(path: &str) -> &str {
    path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or("file")
}

/// The part of the name after the last dot, in lower case.
pub fn extension(path: &str) -> String {
    let extension = name(path).rsplit_once('.').map(|(_, extension)| extension);
    extension.unwrap_or_default().to_ascii_lowercase()
}

/// An image that the app can show.
pub fn is_image(path: &str) -> bool {
    matches!(extension(path).as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
}

/// A sound that the programs which play here may know. They read nothing in an `m4a`.
pub fn is_sound(path: &str) -> bool {
    matches!(extension(path).as_str(), "mp3" | "wav" | "ogg" | "opus" | "flac")
}

pub fn is_video(path: &str) -> bool {
    matches!(extension(path).as_str(), "mp4" | "webm" | "mov" | "mkv" | "avi")
}

/// Documents and media, which only show something when they are opened. Everything else might run.
pub fn can_open(path: &str) -> bool {
    #[rustfmt::skip]
    const TYPES: &[&str] = &[
        "pdf", "txt", "md", "csv", "tsv", "json", "yaml", "yml", "toml", "xml", "log", "rtf", "doc", "docx",
        "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "epub", "html", "htm", "svg", "tif", "tiff", "heic",
        "avif", "mp3", "wav", "ogg", "flac", "m4a", "opus", "mp4", "webm", "mov", "mkv", "avi", "zip", "tar",
        "gz", "7z", "ics", "eml",
    ];
    is_image(path) || TYPES.contains(&extension(path).as_str())
}

/// The path between quotes at the start of `text`, and what comes after them.
fn quoted(text: &str) -> Option<(&str, &str)> {
    let quote = text.chars().next().filter(|it| "`\"'".contains(*it))?;
    text[1..].split_once(quote)
}

fn is_absolute(path: &str) -> bool {
    let is_drive = matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
    // The path has to go on: a lone slash is no file.
    path.trim_end().len() > 1 && path.starts_with('/') || path.starts_with("~/") || is_drive
}

fn has_extension(path: &str) -> bool {
    let extension = extension(path);
    (1..=8).contains(&extension.len()) && extension.chars().all(|it| it.is_ascii_alphanumeric())
}

/// Follows whether a line is in a block of code, where nothing is a reference.
#[derive(Default)]
pub struct Fence(Option<(char, usize)>);

impl Fence {
    /// Whether the next line belongs to a block of code.
    pub fn covers(&mut self, line: &str) -> bool {
        let line = line.trim();
        let mark = line.chars().next().filter(|it| "`~".contains(*it)).and_then(|mark| {
            let rest = line.trim_start_matches(mark);
            let length = line.len() - rest.len();
            // Three of them around words are code within the line.
            (length >= 3 && !(mark == '`' && rest.contains('`'))).then_some((mark, length, rest))
        });
        match (self.0, mark) {
            (None, None) => return false,
            (None, Some((mark, length, _))) => self.0 = Some((mark, length)),
            (Some((open, least)), Some((mark, length, ""))) if mark == open && length >= least => {
                self.0 = None
            }
            _ => {}
        }
        true
    }
}

#[derive(Default)]
struct Parts(Vec<Part>);

impl Parts {
    fn text(&mut self, text: &str) {
        match self.0.last_mut() {
            _ if text.is_empty() => {}
            Some(Part::Text(last)) => last.push_str(text),
            _ => self.0.push(Part::Text(text.to_owned())),
        }
    }

    fn finish(mut self) -> Vec<Part> {
        self.0.retain(|part| !matches!(part, Part::Text(text) if text.trim().is_empty()));
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::{self, letters};
    use proptest::prelude::*;

    #[test]
    fn shows_no_files_of_others() {
        let text =
            "![a](https://a.example/x.png) and `![b](c)`\nMEDIA:/etc/passwd\n```\n![c](d)\n```\n![e](f)";
        let shown =
            "[a](https://a.example/x.png) and `![b](c)`\nMEDIA:/etc/passwd\n```\n![c](d)\n```\n[e](f)";
        assert_eq!(without_files(text), shown);
    }

    #[test]
    fn an_image_of_others_cannot_hide() {
        assert_eq!(without_files("Hi !![a](b) and !!![c](d)"), "Hi [a](b) and [c](d)");
        assert_eq!(without_files("One ` and ![a](b)"), "One ` and [a](b)", "that isn't code");
        assert_eq!(without_files("`![a](b)` and `![c](d)"), "`![a](b)` and `[c](d)");
    }

    #[test]
    fn the_line_after_a_file_stays_a_line() {
        let file = || Part::File("/a.png".into());
        let expected = [text("See "), file(), text(" for it\nThen more")];
        assert_eq!(split_reply("See MEDIA:/a.png for it\nThen more", false), expected);
        assert_eq!(split_reply("See MEDIA:`/a.png` for it\nThen more", false), expected);
    }

    #[test]
    fn a_lone_slash_is_no_file() {
        for line in ["Use MEDIA:/ for the root", "MEDIA:/... or so"] {
            assert_eq!(split_reply(line, false), [text(line)]);
        }
    }

    #[test]
    fn a_name_with_a_backtick_is_read_again() {
        for write in [file_reference, image_reference] {
            let message = write("/srv/a`b.png") + " Look";
            assert_eq!(split_message(&message), (vec!["/srv/a`b.png".into()], "Look".into()));
        }
    }

    #[test]
    fn keeps_the_files_of_a_message() {
        let text = "[Image attached at: /srv/a.jpg]\n@file:notes.txt @file:`my list.png`\n\nCompare them";
        let (kept, words) = split_kept(text);
        assert_eq!(words, "Compare them");
        let kept = kept.iter().map(|it| (it.reference(), it.is_seen)).collect::<Vec<_>>();
        let expected =
            [("@file:/srv/a.jpg", true), ("@file:notes.txt", false), ("@file:`my list.png`", false)];
        assert_eq!(kept, expected.map(|(name, is_seen)| (name.to_owned(), is_seen)));
        assert_eq!(split_kept("Just words"), (vec![], "Just words".into()));
    }

    #[test]
    fn writes_what_hermes_reads() {
        let write = |path: &str| path_reference(false, path);
        assert_eq!(write("src/a-b_c.rs").as_deref(), Some("@file:src/a-b_c.rs"));
        assert_eq!(path_reference(true, "src/chat/").as_deref(), Some("@folder:src/chat/"));
        assert_eq!(write("my docs/a b.pdf").as_deref(), Some("@file:`my docs/a b.pdf`"));
        assert_eq!(write("a(1).txt").as_deref(), Some("@file:`a(1).txt`"));
        assert_eq!(write("it`s here").as_deref(), Some("@file:\"it`s here\""));
        for odd in ["really?", "v1.", "x:12", "x:3-9"] {
            assert_eq!(write(odd), Some(format!("@file:`{odd}`")), "{odd}");
        }
        assert_eq!((write("a:b"), write("x:1-")), (Some("@file:a:b".into()), Some("@file:x:1-".into())));
        assert_eq!((write("a\nb"), write("`\"' "), write("")), (None, None, None));
        // The app reads it back.
        for path in ["a b.txt", "a(1).txt", "it`s here", "x:12"] {
            assert_eq!(split_message(&write(path).unwrap()).0, [path], "{path}");
        }
    }

    #[test]
    fn finds_references_anywhere() {
        for text in ["@file:a", "see @file:a.rs now", "(@folder:`a b`)", "x\n@file:a", "é @file:ü"] {
            assert!(names_files(text), "{text}");
        }
        for text in ["mail@file:a", "a/@file:a", "@file: a", "@file:", "@diff", "@image:/a.png", "file:a"] {
            assert!(!names_files(text), "{text}");
        }
    }

    #[test]
    fn hides_what_hermes_adds() {
        let attached = "\n\n--- Attached Context ---\n\n📄 @file:a.rs (3 tokens)\n```rust\nfn a() {}\n```";
        let warnings = "\n\n--- Context Warnings ---\n- @file:b: file not found";
        for added in [attached, warnings, &format!("{warnings}{attached}")] {
            assert_eq!(authored(&format!("Read @file:a.rs{added}")), "Read @file:a.rs", "{added}");
        }
        let pictured = format!("@file:a.rs{attached}\n@image:/x/p.png\n[screenshot]");
        assert_eq!(authored(&pictured), "@file:a.rs\n@image:/x/p.png\n[screenshot]");
        assert_eq!(authored(&format!("@diff{attached}")), "@diff");
        // The user's own words stay, whatever they are.
        for own in [
            format!("No reference{attached}"),
            "@file:a.rs\n\n--- Attached Context ---\n\nmy own list".into(),
            "@file:a.rs\n\n--- Context Warnings ---\nnone".into(),
        ] {
            assert_eq!(authored(&own), own);
        }
        let preview = "look @file:a.rs --- Attached Context --- 📄 @file:a…";
        assert_eq!(authored_preview(preview), "look @file:a.rs");
        assert_eq!(authored_preview("look @file:a.rs  --- Attach..."), "look @file:a.rs");
        assert_eq!(authored_preview("a --- Attached Context"), "a --- Attached Context");
        assert_eq!(authored_preview("@file:a --- my own"), "@file:a --- my own");
    }

    #[test]
    fn finds_blocks_of_code() {
        let text = "Hi\n\n```rust ignore\nfn a() {\n\n}\n```\n```\nplain\n```\n- x\n  ```js\n  1\n  ```\n~~~sh\nls\n```";
        let blocks = [("rust", "fn a() {\n\n}"), ("sh", "ls\n```")];
        assert_eq!(code_blocks(text), blocks.map(|(language, text)| (language.into(), text.into())));
        assert_eq!(code_blocks("```rust\n```"), [("rust".into(), String::new())]);
    }

    fn text(text: &str) -> Part {
        Part::Text(text.into())
    }

    fn file(path: &str) -> Part {
        Part::File(path.into())
    }

    #[test]
    fn splits_long_text_between_paragraphs() {
        let words = "word ".repeat(200);
        let text = format!(
            "{words}\n\n## Title\n\n{words}\n\n```\na\n\nb\n```\n\n- one {words}\n\n- two\n\n  more\n\nEnd"
        );
        let blocks = split_blocks(&text);
        assert_eq!(blocks.concat(), text);
        let starts: Vec<_> = blocks.iter().map(|block| &block[..3]).collect();
        assert_eq!(starts, ["wor", "```", "End"]);
        // The end of the text changes only the last block.
        assert_eq!(split_blocks(&text[..text.len() - 3])[..2], blocks[..2]);
        assert_eq!(split_blocks(&format!("{text}\n\n[a]: https://example.com")).len(), 1);
        assert_eq!(split_blocks("Short\n\ntext"), ["Short\n\ntext"]);
    }

    #[test]
    fn a_formula_stays_in_one_block() {
        let words = "word ".repeat(400);
        for (start, end) in [("$$", "$$"), ("\\[", "\\]")] {
            let formula = format!("{start}\na = b\n\n# c\n{end}\n\n");
            let text = format!("{words}\n\n{formula}{words}\n\nEnd");
            let blocks = split_blocks(&text);
            assert!(blocks.len() > 1 && blocks.iter().any(|block| block.contains(&formula)), "{blocks:?}");
            assert_eq!(blocks.concat(), text);
        }
    }

    #[test]
    fn code_can_hold_shorter_fences() {
        let words = "word ".repeat(200);
        let text = format!("````md\n```\n{words}\n```\n\n{words}\n````\n\nEnd");
        assert_eq!(split_blocks(&text).last(), Some(&"End"));
        assert_eq!(split_blocks(&text).len(), 2);
    }

    #[test]
    fn finds_the_files_of_a_reply() {
        let split = |text| split_reply(text, false);
        assert_eq!(split("Just text"), [text("Just text")]);
        assert_eq!(
            split("Here:\nMEDIA:/tmp/a.png\nDone"),
            [text("Here:\n"), file("/tmp/a.png"), text("Done")]
        );
        assert_eq!(split("- `MEDIA:/tmp/a.pdf`\n"), [file("/tmp/a.pdf")]);
        assert_eq!(split("MEDIA:/tmp/My report v1.2.pdf"), [file("/tmp/My report v1.2.pdf")]);
        assert_eq!(split("MEDIA:\"/tmp/My file\""), [file("/tmp/My file")]);
        assert_eq!(split("See MEDIA:/tmp/a.csv."), [text("See "), file("/tmp/a.csv"), text(".")]);
        assert_eq!(split("MEDIA:/a.png MEDIA:~/b.png"), [file("/a.png"), file("~/b.png")]);
        assert_eq!(split(r"MEDIA:C:\x\a.png"), [file(r"C:\x\a.png")]);
    }

    #[test]
    fn leaves_other_text_alone() {
        for same in [
            "Use MEDIA:path here",
            "MULTIMEDIA:/a.png",
            "```\nMEDIA:/tmp/a.png\n```\n",
            "Hi ![a](b)",
            "MEDIA:/",
        ] {
            assert_eq!(split_reply(same, false), [text(same)], "{same}");
        }
    }

    #[test]
    fn waits_for_the_end_of_a_path() {
        assert_eq!(split_reply("Here:\nMEDIA:/tmp/a.p", true), [text("Here:\n")]);
        assert_eq!(split_reply("MEDIA:/tmp/a.png\nMore", true), [file("/tmp/a.png"), text("More")]);
        assert_eq!(split_reply("MEDIA:/tmp/a", true), []);
    }

    #[test]
    fn finds_markdown_images() {
        let remote = Part::Remote("https://example.com/a.png".into());
        assert_eq!(split_reply("A\n![x](https://example.com/a.png)\n", false), [text("A\n"), remote]);
        assert_eq!(split_reply("![x](/tmp/a.png)", false), [file("/tmp/a.png")]);
        assert_eq!(split_reply("![x](http://example.com/a.png)", false).len(), 1);
    }

    #[test]
    fn splits_a_message() {
        let (files, words) =
            split_message("@file:`my docs/a b.pdf`\n@image:/x/c.png\n[image]\n\nWhat is it?");
        assert_eq!(files, ["my docs/a b.pdf", "/x/c.png"]);
        assert_eq!(words, "What is it?");
        assert_eq!(split_message("one\n\n@file:a\n@file:b\n\ntwo\n\n\nthree").1, "one\n\ntwo\n\n\nthree");
        assert_eq!(split_message("[Image attached at: /x/c.png]").0, ["/x/c.png"]);
        assert_eq!(split_message("mail me@file:x or [image]"), (vec![], "mail me@file:x or [image]".into()));
        let own = format!("{}\n{}\n\nHi\nyou", image_reference("a/b c.png"), file_reference("d.txt"));
        assert_eq!(split_message(&own), (vec!["a/b c.png".into(), "d.txt".into()], "Hi\nyou".into()));
        assert_eq!(summary(&own), "b c.png d.txt Hi you");
    }

    #[test]
    fn a_preview_is_the_box_of_its_file() {
        let file = |path: &str| Part::File(path.into());
        let text = |text: &str| Part::Text(text.into());
        let page = "Here:\n\n::preview{file=\"/srv/my page.html\"}\n\nDone.";
        assert_eq!(split_reply(page, false), [text("Here:\n\n"), file("/srv/my page.html"), text("\nDone.")]);
        // It comes letter by letter.
        assert_eq!(split_reply("Here:\n\n::preview{file=\"/srv/my", true), [text("Here:\n\n")]);
        // Where it is, or what it means, isn't known.
        for unknown in ["::preview{file=\"page.html\"}", "::preview{id=1}", "a ::preview{file=\"/a.html\"}"] {
            assert_eq!(split_reply(unknown, false), [text(unknown)]);
        }
        let code = "```\n::preview{file=\"/a.html\"}\n```";
        assert_eq!(split_reply(code, false), [text(code)]);
    }

    #[test]
    fn opens_only_documents() {
        assert!(["a.mp3", "b.WAV", "c.ogg", "d.opus", "e.flac"].into_iter().all(is_sound));
        assert!(!["a.m4a", "b.mp4", "c.txt", "mp3", "d.mp3.sh"].into_iter().any(is_sound));
        assert!(["a.mp4", "b.MOV", "c.webm", "d.mkv", "e.avi"].into_iter().all(is_video));
        assert!(!["a.mp3", "b.png"].into_iter().any(is_video));
        assert!(["/a/b.PDF", "c.jpg", "d.docx"].into_iter().all(can_open));
        assert!(!["a.sh", "b.desktop", "c.exe", "d", "e.pdf.js", ".pdf/x"].into_iter().any(can_open));
        assert_eq!((name("/a/b.txt"), name(r"C:\x\y.z"), name("/")), ("b.txt", "y.z", "file"));
    }

    /// The signs of this file.
    const MARKS: &[&str] = &[
        "MEDIA:",
        "$$",
        "\n$$\n",
        "\n\\[",
        "\\]\n",
        "MEDIA:/srv/a.png",
        "MEDIA:`/srv/my a.png`",
        "MEDIA:~/é.pdf",
        "@file:",
        "@image:",
        "@folder:",
        "@file:`a b`",
        "@image:\"é\"",
        "\n[Image attached at: /a.png]\n",
        "[image]",
        "[screenshot]",
        "```rust\n",
        "~~~",
        "# ",
        "- ",
        "1. ",
        "---",
        " --- ",
        "Attached Context ---",
        "\n\n--- Attached Context ---\n\n",
        "\n\n--- Context Warnings ---\n- ",
        "📄 ",
        "...",
    ];

    /// The letters in any order, without these marks.
    fn sorted(text: &str, marks: &[&str]) -> Vec<char> {
        let text = marks.iter().fold(text.to_owned(), |text, mark| text.replace(mark, ""));
        let mut letters = letters(&text).chars().collect::<Vec<_>>();
        letters.sort_unstable();
        letters
    }

    proptest! {
        #[test]
        fn a_reply_loses_only_marks(text in random::text(MARKS)) {
            split_reply(&text, true);
            // The words beside an image that is alone on its line aren't shown.
            let text = text.replace("![", "");
            // These end a path, or stand around it.
            let words = |text: &str| {
                let text = text.replace("MEDIA", " ").replace(|it| ".,;:!?()[]{}<>*`\"'-".contains(it), " ");
                text.split_whitespace().map(str::to_owned).collect::<Vec<_>>()
            };
            let parts = split_reply(&text, false).into_iter().map(|part| match part {
                Part::Text(text) => text,
                Part::File(path) | Part::Remote(path) => format!(" {path} "),
            });
            prop_assert_eq!(words(&parts.collect::<String>()), words(&text));
        }

        #[test]
        fn a_message_loses_only_marks(text in random::text(MARKS)) {
            const SIGNS: [&str; 9] =
                ["@file:", "@image:", "[Image attached at:", "[image", "[screenshot", "]", "`", "\"", "'"];
            let (files, words) = split_message(&text);
            prop_assert_eq!(sorted(&(files.concat() + &words), &SIGNS), sorted(&text, &SIGNS));
            let (kept, own) = split_kept(&text);
            prop_assert_eq!((kept.len(), &own), (files.len(), &words));
            prop_assert!(!files.is_empty() || words == text.lines().collect::<Vec<_>>().join("\n").trim());
            _ = (summary(&text), readable(&text), code_blocks(&text));
        }

        #[test]
        fn blocks_are_the_whole_text(text in random::text(MARKS)) {
            let text = text.repeat(1 + 3 * MIN_BLOCK / text.len().max(1));
            prop_assert_eq!(split_blocks(&text).concat(), text);
        }

        #[test]
        fn a_path_is_read_as_it_was_written(path in random::text(MARKS), words in random::text(MARKS)) {
            let is_one_line = !path.contains(['\n', '\r']) && !path.is_empty();
            let has_quote = ['`', '"', '\''].iter().any(|quote| !path.contains(*quote));
            let written = [path_reference(false, &path), Some(file_reference(&path)), Some(image_reference(&path))];
            for written in written.into_iter().flatten().filter(|_| is_one_line && has_quote) {
                let (files, _) = split_message(&format!("{written} {words}"));
                prop_assert_eq!(files.first(), Some(&path));
            }
        }

        #[test]
        fn others_name_no_image(text in random::text(MARKS)) {
            let shown = without_files(&text);
            prop_assert_eq!(shown.replace('!', ""), text.replace('!', ""));
            let text = text.replace("~~~", "").replace("```", "").replace('`', "");
            prop_assert!(!without_files(&text).contains("!["));
        }

        #[test]
        fn what_hermes_added_is_after_the_message(text in random::text(MARKS)) {
            let own = authored(&text);
            prop_assert!(own == text || text.contains("\n\n--- "));
            prop_assert!(matches!(&own, Cow::Owned(_)) || text.starts_with(&*own));
            prop_assert!(text.starts_with(authored_preview(&text)));
            names_files(&text);
        }
    }
}
