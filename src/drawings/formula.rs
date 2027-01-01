//! Finds out which signs in an answer are formulas, and writes them as GPUI Kit reads them: `$..$` in the line, and `$$`
//! on lines of their own. A sign that is money or the name of a variable gets a `\` before it, so that it stays text.
//!
//! The rules are those of the official app (`apps/desktop/src/lib/markdown-preprocess.ts`), and a few more for names such
//! as `$PATH`. If in doubt, it is text.

use super::{draw::Kind, kind_of};
use crate::refs::Fence;
use std::borrow::Cow;

/// The ways to write a formula on its own: how it begins, how it ends.
const DISPLAY: [(&str, &str); 4] = [("\\\\[", "\\\\]"), ("\\[", "\\]"), ("[/math]", "[/math]"), ("$$", "$$")];

/// The same in the line, apart from the dollar signs.
const INLINE: [(&str, &str); 3] = [("\\\\(", "\\\\)"), ("\\(", "\\)"), ("[/inline]", "[/inline]")];

/// A text as GPUI Kit gets it, and the sources in it that are drawn.
pub struct Prepared<'a> {
    pub text: Cow<'a, str>,
    pub found: Vec<(Kind, String)>,
}

/// Prepares a text. All that isn't a formula is drawn as it was.
pub fn prepared(text: &str) -> Prepared<'_> {
    let has = |signs: &[&str]| signs.iter().any(|sign| text.contains(sign));
    let has_formula = has(&["$", "\\(", "\\[", "[/math]", "[/inline]"]);
    if !has_formula && !has(&["```", "~~~"]) {
        return Prepared { text: Cow::Borrowed(text), found: Vec::new() };
    }
    let lines = text.split_inclusive('\n').map(Line::new).collect::<Vec<_>>();
    let code = code_lines(&lines);
    let mut found = blocks(&lines, &code);
    if !has_formula {
        return Prepared { text: Cow::Borrowed(text), found };
    }
    // One alone can't be the start and the end of something.
    let escapes = text.matches('$').count() > 1;
    let mut out = Out { text: String::with_capacity(text.len() + 32), found: Vec::new() };
    let mut index = 0;
    while let Some(line) = lines.get(index) {
        if code[index] {
            out.push_str(line.whole);
            index += 1;
            continue;
        }
        let end = code[index..].iter().position(|is_code| *is_code).map_or(lines.len(), |it| index + it);
        let start = out.text.len();
        match block(&lines[index..end], &mut out) {
            0 => {
                out.push_str(line.lead);
                in_line(line.body, escapes, &mut out);
                out.push_str(line.end);
                index += 1;
            }
            count => {
                index += count;
                let mut source = out.text[start..].lines().skip(1).collect::<Vec<_>>();
                source.pop();
                let source = source.join("\n");
                out.found.push((Kind::Formula, source));
            }
        }
    }
    found.append(&mut out.found);
    Prepared { text: Cow::Owned(out.text), found }
}

/// The text that is written, and its formulas so far.
struct Out {
    text: String,
    found: Vec<(Kind, String)>,
}

impl Out {
    fn push_str(&mut self, text: &str) {
        self.text.push_str(text);
    }

    fn formula(&mut self, sign: &str, source: &str) {
        [sign, source, sign].iter().for_each(|part| self.push_str(part));
        self.found.push((Kind::Inline, source.to_owned()));
    }
}

/// The blocks of code that are drawn, once they have their last line.
fn blocks(lines: &[Line], code: &[bool]) -> Vec<(Kind, String)> {
    let mut found = Vec::new();
    let mut open: Option<(char, usize, Option<Kind>, String)> = None;
    for (line, _) in lines.iter().zip(code).filter(|(_, is_code)| **is_code) {
        match (&mut open, fence(line.body)) {
            (Some((sign, least, ..)), Some((other, count, ""))) if *sign == other && count >= *least => {
                found.extend(open.take().and_then(|(_, _, kind, source)| Some((kind?, source))));
            }
            (Some((_, _, _, source)), _) => source.push_str(line.whole),
            (None, Some((sign, count, language))) => {
                let kind = language.split_whitespace().next().and_then(kind_of);
                open = Some((sign, count, kind, String::new()));
            }
            (None, None) => {}
        }
    }
    found
}

/// A line without what makes it part of a quote or a list.
struct Line<'a> {
    whole: &'a str,
    lead: &'a str,
    body: &'a str,
    /// The spaces at its end, and its break.
    end: &'a str,
}

impl<'a> Line<'a> {
    fn new(whole: &'a str) -> Self {
        let rest = whole.trim_start_matches([' ', '\t', '>']);
        let digits = rest.trim_start_matches(|it: char| it.is_ascii_digit());
        let marker = match digits.len() < rest.len() {
            true => digits.strip_prefix(['.', ')']),
            false => rest.strip_prefix(['-', '*', '+']),
        };
        let rest = marker.filter(|it| it.starts_with([' ', '\t'])).unwrap_or(rest);
        let rest = rest.trim_start_matches([' ', '\t']);
        let body = rest.trim_end();
        Self { whole, lead: &whole[..whole.len() - rest.len()], body, end: &rest[body.len()..] }
    }

    fn ending(&self) -> &'static str {
        if self.whole.ends_with("\r\n") { "\r\n" } else { "\n" }
    }

    /// What a further line of the same quote or point of a list starts with.
    fn next_lead(&self) -> String {
        self.lead.chars().map(|it| if matches!(it, '>' | '\t') { it } else { ' ' }).collect()
    }
}

/// Which lines are code.
fn code_lines(lines: &[Line]) -> Vec<bool> {
    let mut fence = Fence::default();
    let (mut is_after_blank, mut is_indented, mut is_in_list) = (true, false, false);
    let line = |line: &Line| {
        if fence.covers(line.body) {
            (is_after_blank, is_indented) = (false, false);
            return true;
        }
        if line.body.is_empty() {
            is_after_blank = true;
            return is_indented;
        }
        let is_deep = line.whole.starts_with("    ") || line.whole.starts_with('\t');
        // Within a list, that is only another paragraph.
        is_indented = is_deep && !is_in_list && (is_after_blank || is_indented);
        if !line.whole.starts_with([' ', '\t']) {
            is_in_list = line.lead.trim_start_matches(['>', ' ']).chars().any(|it| !it.is_whitespace());
        }
        is_after_blank = false;
        is_indented
    };
    lines.iter().map(line).collect()
}

/// The signs of the first or last line of a block of code: which, how many, and what is after them.
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let sign = line.chars().next().filter(|it| "`~".contains(*it))?;
    let rest = line.trim_start_matches(sign);
    let count = line.len() - rest.len();
    (count >= 3).then(|| (sign, count, rest.trim()))
}

/// Writes a formula on lines of its own, if there is one at the start, and says how many lines it takes.
fn block(lines: &[Line], out: &mut Out) -> usize {
    let first = &lines[0];
    let Some((rest, close)) =
        DISPLAY.iter().find_map(|(open, close)| Some((first.body.strip_prefix(open)?, *close)))
    else {
        return 0;
    };
    let is_dollar = close == "$$";
    let (lead, ending) = (first.next_lead(), first.ending());
    let mut write = |parts: &[&str]| parts.iter().for_each(|part| out.push_str(part));
    let content = rest.trim();
    if content.is_empty() {
        // Without its end, it goes on in GPUI Kit, which shows it as code.
        let Some(end) = lines.iter().skip(1).position(|line| line.body == close) else { return 0 };
        let end = end + 1;
        if !is_dollar && lines[1..end].iter().any(|line| line.body.contains("$$")) {
            return 0;
        }
        write(&[first.lead, "$$", first.end]);
        lines[1..end].iter().for_each(|line| write(&[line.whole]));
        write(&[lines[end].lead, "$$", lines[end].end]);
        return end + 1;
    }
    if let Some((content, after)) = content.split_once(close) {
        let content = content.trim();
        let is_alone = after.is_empty() && !content.is_empty() && !content.contains('$');
        if !is_alone || !(is_dollar || is_math(content)) {
            return 0;
        }
        write(&[first.lead, "$$", ending, &lead, content, ending, &lead, "$$", first.end]);
        return 1;
    }
    // GPUI Kit would lose the first line, and only knows an end that is alone on its line.
    let paragraph = lines.iter().skip(1).take_while(|line| !line.body.is_empty());
    let mut ends = paragraph.enumerate().filter(|(_, line)| line.body.contains(close));
    let Some((end, last)) =
        ends.next().and_then(|(end, line)| Some((end + 1, line.body.strip_suffix(close)?)))
    else {
        return 0;
    };
    if last.contains(close) || !is_dollar && content.contains("$$") {
        return 0;
    }
    write(&[first.lead, "$$", ending, &lead, content, ending]);
    lines[1..end].iter().for_each(|line| write(&[line.whole]));
    if !last.trim().is_empty() {
        write(&[lines[end].lead, last.trim_end(), ending]);
    }
    write(&[&lines[end].next_lead(), "$$", lines[end].end]);
    end + 1
}

/// How the formula ends that goes on after this line, for one that started before it with `end`, or starts in it.
pub fn formula_end(line: &str, end: Option<&'static str>) -> Option<&'static str> {
    if end.is_some() {
        return end.filter(|end| !line.contains(end));
    }
    let body = Line::new(line).body;
    let (rest, close) = DISPLAY.iter().find_map(|(open, close)| Some((body.strip_prefix(open)?, *close)))?;
    (!rest.contains(close)).then_some(close)
}

/// Whether a text between signs that also mean something else looks like a formula, and not like `\[1\]`.
fn is_math(text: &str) -> bool {
    let is_letter = text.chars().count() == 1 && text.chars().all(char::is_alphabetic);
    is_letter || text.contains(['\\', '=', '^', '_', '+', '<', '>', '{'])
}

/// Writes a line with its formulas. Code in it stays as it is.
fn in_line(line: &str, escapes: bool, out: &mut Out) {
    let mut rest = line;
    let mut before = None;
    while let Some(sign) = rest.chars().next() {
        let length = match sign {
            '`' => {
                let marks = rest.len() - rest.trim_start_matches('`').len();
                code_end(rest, marks).unwrap_or(marks)
            }
            'h' if rest.starts_with("http://") || rest.starts_with("https://") => {
                rest.find(|it: char| it.is_whitespace() || "<>)`\"".contains(it)).unwrap_or(rest.len())
            }
            '\\' | '[' => match written_out(rest, out) {
                Some(length) => {
                    (before, rest) = (Some('$'), &rest[length..]);
                    continue;
                }
                // What is after a `\` means nothing.
                None if sign == '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
                None => 1,
            },
            '$' => match dollars(rest, before) {
                0 if escapes => {
                    out.push_str("\\");
                    1
                }
                0 => 1,
                length => {
                    let marks = rest.len() - rest.trim_start_matches('$').len();
                    if let Some(source) = rest.get(marks..length - marks.min(length)) {
                        out.found.push((Kind::Inline, source.to_owned()));
                    }
                    length
                }
            },
            _ => sign.len_utf8(),
        };
        out.push_str(&rest[..length]);
        before = rest[..length].chars().next_back();
        rest = &rest[length..];
    }
}

/// Where code in the line ends that starts with this many signs.
fn code_end(text: &str, marks: usize) -> Option<usize> {
    let mut end = marks;
    while let Some(start) = text[end..].find('`') {
        let from = end + start;
        end = text.len() - text[from..].trim_start_matches('`').len();
        if end - from == marks {
            return Some(end);
        }
    }
    None
}

/// Writes a formula such as `\(x\)` with dollar signs, and says how long it was.
fn written_out(text: &str, out: &mut Out) -> Option<usize> {
    let find = |(open, close): &(&str, &str)| {
        let (content, _) = text.strip_prefix(open)?.split_once(close)?;
        let length = open.len() + content.len() + close.len();
        let content = content.trim();
        (!content.is_empty() && !content.contains(['$', '`'])).then_some((content, length))
    };
    if let Some((content, length)) = INLINE.iter().find_map(find) {
        out.formula("$", content);
        return Some(length);
    }
    let (content, length) = DISPLAY.iter().find_map(find).filter(|(content, _)| is_math(content))?;
    out.formula("$$", content);
    Some(length)
}

/// How long the formula is that starts with this sign, or none if it is only a sign.
fn dollars(text: &str, before: Option<char>) -> usize {
    let signs = text.len() - text.trim_start_matches('$').len();
    if signs > 1 {
        let marks = &text[..signs];
        let end = text[signs..].find(marks).map(|it| signs + it + signs);
        return end.filter(|end| !text[*end..].starts_with('$')).unwrap_or(signs);
    }
    let Some(end) = closing(text) else { return 0 };
    let (body, after) = (&text[1..end], text[end + 1..].chars().next());
    let is_amount = is_amount(&text[1..], before);
    let ends_at_amount = is_amount && self::is_amount(&text[end + 1..], body.chars().next_back());
    if !ends_at_amount && is_formula(body, after, is_amount) { end + 1 } else { 0 }
}

/// The place of the next sign that is alone and has no `\` before it.
fn closing(text: &str) -> Option<usize> {
    let mut before = '$';
    let mut is_escaped = false;
    for (index, sign) in text.char_indices().skip(1) {
        let is_alone = before != '$' || index == 1;
        if sign == '$' && !is_escaped && is_alone && !text[index + 1..].starts_with('$') {
            return Some(index).filter(|it| *it > 1);
        }
        is_escaped = sign == '\\' && !is_escaped;
        before = sign;
    }
    None
}

/// Whether an amount of money is after a sign: `$5`, or `US$ 5` with a space.
fn is_amount(after: &str, before: Option<char>) -> bool {
    let is_number = |text: &str| text.starts_with(|it: char| it.is_ascii_digit());
    let is_spaced = || after.strip_prefix([' ', '\u{a0}']).is_some_and(is_number);
    is_number(after) || before.is_some_and(|it| it.is_ascii_alphabetic()) && is_spaced()
}

/// Whether the text between two signs is a formula. `after` is what comes right after the second one.
fn is_formula(body: &str, after: Option<char>, is_amount: bool) -> bool {
    let text = body.trim();
    let is_after = |test: fn(char) -> bool| after.is_some_and(test);
    let is_spaced = body.starts_with(char::is_whitespace);
    if text.is_empty()
        || is_spaced != body.ends_with(char::is_whitespace)
        || is_spaced && !is_math(text)
        || is_after(char::is_numeric)
        || text.contains("://")
        || text.chars().any(is_east_asian)
        || is_prose(text)
    {
        return false;
    }
    // An amount or a name goes on, such as in `$5-$10` and `$HOME/$USER`.
    let mut signs = text.chars().rev();
    let ends_open = signs.next().is_some_and(|it| "+-*/=<>^_,;:(\"[{".contains(it));
    let before = signs.next();
    if ends_open && before.is_some_and(|it| is_amount || !matches!(it, '^' | '_')) {
        return false;
    }
    if !is_after(|it| it.is_alphabetic() || it == '\\') {
        return true;
    }
    match is_amount {
        true => text.contains(['\\', '+', '*', '/', '=', '<', '>', '^', '_', '{', '}']),
        false => !is_variable(text),
    }
}

/// Whether it is a name such as `PATH`, which can stand right before another one.
fn is_variable(text: &str) -> bool {
    text.len() > 1 && text.bytes().all(|it| it.is_ascii_uppercase() || it.is_ascii_digit() || it == b'_')
}

/// Whether there are two words next to each other, as in no formula.
fn is_prose(text: &str) -> bool {
    let is_word = |word: &str| {
        let word = word.trim_end_matches([',', '.', ';', ':']);
        word.chars().count() > 2 && word.chars().all(char::is_alphabetic)
    };
    let words = text.split_whitespace().map(is_word).collect::<Vec<_>>();
    !text.contains('\\') && words.windows(2).any(|pair| pair[0] && pair[1])
}

fn is_east_asian(letter: char) -> bool {
    matches!(letter, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;

    fn prepared(text: &str) -> String {
        super::prepared(text).text.into_owned()
    }

    /// The text as it is seen, with each formula in `⟨..⟩`, or `⟦..⟧` if it is on its own.
    fn seen(text: &str) -> String {
        let text = prepared(text);
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(sign) = rest.chars().next() {
            let length = match sign {
                '\\' if rest[1..].starts_with('$') => {
                    out.push('$');
                    2
                }
                '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
                '`' => rest[1..].find('`').map_or(1, |it| it + 2),
                '$' => {
                    let marks = if rest.starts_with("$$") { "$$" } else { "$" };
                    let inner = &rest[marks.len()..];
                    let mut end = 0;
                    while let Some(it) = inner[end..].find(marks) {
                        end += it;
                        // An odd number of `\` before it belongs to it.
                        let slashes = inner[..end].len() - inner[..end].trim_end_matches('\\').len();
                        if slashes.is_multiple_of(2) {
                            break;
                        }
                        end += marks.len();
                    }
                    let (open, close) = if marks == "$$" { ("⟦", "⟧") } else { ("⟨", "⟩") };
                    if inner[end..].starts_with(marks) {
                        out.extend([open, inner[..end].trim(), close]);
                        rest = &inner[end + marks.len()..];
                        continue;
                    }
                    out.push_str(marks);
                    rest = inner;
                    continue;
                }
                _ => sign.len_utf8(),
            };
            if !(sign == '\\' && rest[1..].starts_with('$')) {
                out.push_str(&rest[..length]);
            }
            rest = &rest[length..];
        }
        out
    }

    #[test]
    fn money_is_text() {
        let texts = [
            "$5 and $10",
            "It costs $20.",
            "It costs $20, and $30 with taxes, or 40$ in all.",
            "US$ 3",
            "US$ 1,200 vs AU$ 40",
            "$5-$10",
            "$1,299 total, $99 off",
            "$5, then $10",
            "Saldo R$ 1.000 e diferença R$ 200.",
            "R$800 mil, dos quais R$ 9.876,54 pagos.",
            "$5 per month, or 10$",
            "($5/$10)",
            "$1.50/$2.50",
        ];
        texts.iter().for_each(|text| assert_eq!(seen(text), *text));
    }

    #[test]
    fn names_are_text() {
        let texts = [
            "$PATH",
            "$PATH and $HOME",
            "$PATH, $HOME, $USER",
            "$HOME/$USER",
            "$PATH:$HOME",
            "$A_$B",
            "$PATH$HOME",
            "\"$foo\" and \"$bar\"",
            "{$a}, {$b}",
            "Say $x is set and that costs 5$",
        ];
        texts.iter().for_each(|text| assert_eq!(seen(text), *text));
        // An address gets nothing that would be a part of it.
        assert_eq!(prepared("https://example.com/$a/$b"), "https://example.com/$a/$b");
    }

    #[test]
    fn finds_formulas_in_the_line() {
        let cases = [
            ("$x$", "⟨x⟩"),
            ("The $n$th of $k$.", "The ⟨n⟩th of ⟨k⟩."),
            ("\\(x^2\\) and \\( y \\)", "⟨x^2⟩ and ⟨y⟩"),
            ("\\\\(x^2\\\\)", "⟨x^2⟩"),
            ("[/inline]x[/inline]", "⟨x⟩"),
            ("$f'$, $A^+$, $|x|$, $=$ and $1$-$5$", "⟨f'⟩, ⟨A^+⟩, ⟨|x|⟩, ⟨=⟩ and ⟨1⟩-⟨5⟩"),
            ("From \\[a = b\\] on", "From ⟦a = b⟧ on"),
            ("$PATH and $x^2$", "$PATH and ⟨x^2⟩"),
            ("$\\text{two words here}$", "⟨\\text{two words here}⟩"),
        ];
        cases.iter().for_each(|(text, expected)| assert_eq!(seen(text), *expected, "{text}"));
        // These are only brackets.
        for text in ["See \\[1\\] and \\[note\\](x)", "\\[1\\]", "a \\[ b"] {
            assert_eq!(prepared(text), text);
        }
    }

    /// The cases of `markdown-text.test.ts` in the official app.
    #[test]
    fn agrees_with_the_official_app() {
        let same = [
            "$$5x = 10$$ and more",
            "- The observed outcome might be $4$\n- Because $4\\in A$, event $A$ occurred",
            "$4$",
            "$2/3$",
            "$5x=10$",
            "$4xy$",
            "$10kg$",
            "already \\$5",
            "\\\\$5",
            "valor $ 2 + 2 $ fim",
            "`$$a\nb$$`",
            "$\\sqrt[3]{8}$",
            "$$\n\\sqrt[3]{8} + \\sqrt[4]{16}\n$$",
            "$E = mc^2$ 代入 $x$ 求解",
            "$a$ 与 $b$ 之间的说明",
            "$a$ 甲 $b$ 乙 $c$ 丙",
            "根据 $\\alpha$ 和 $\\beta$ 计算",
            "其中 $\\alpha = 1$，所以",
            "公式 $$E = mc^2$$ 成立",
            "Per the paper, $x[2]\\\\$ is the value.",
            "$a\\\\$ plain",
            "costs \\$5 and $a\\\\$ ok",
        ];
        same.iter().for_each(|text| assert_eq!(prepared(text), *text));
        let cases = [
            ("Probability is $2/3$ and fee is $7.", "Probability is $2/3$ and fee is \\$7."),
            ("$4$ and $10", "$4$ and \\$10"),
            ("$5-$10", "\\$5-\\$10"),
            ("$5 and $x$", "\\$5 and $x$"),
            ("Costs $5 + tax; formula is $x$.", "Costs \\$5 + tax; formula is $x$."),
            ("Costs $5 = base rate; formula is $x$.", "Costs \\$5 = base rate; formula is $x$."),
            ("Costs $5; delta is $-x$.", "Costs \\$5; delta is $-x$."),
            ("Costs $5; result is $(x+1)$.", "Costs \\$5; result is $(x+1)$."),
            ("Costs $5; set is $[1,2]$.", "Costs \\$5; set is $[1,2]$."),
            ("Costs $5; outcome is $4\\in A$.", "Costs \\$5; outcome is $4\\in A$."),
            ("US$ 1,200 vs AU$ 40", "US\\$ 1,200 vs AU\\$ 40"),
            ("- \\[\n  P(A)\n  =\n  P(B)\n  \\]", "- $$\n  P(A)\n  =\n  P(B)\n  $$"),
            ("> \\[\n> P(A)\n>  \\]", "> $$\n> P(A)\n>  $$"),
            ("\\\\(x^2\\\\)", "$x^2$"),
            ("[/inline]x[/inline]", "$x$"),
            ("\\(\\sqrt[3]{8}\\)", "$\\sqrt[3]{8}$"),
            (
                "$$\\begin{aligned}\na &= b\n\\end{aligned}$$",
                "$$\n\\begin{aligned}\na &= b\n\\end{aligned}\n$$",
            ),
            (
                "> $$\\begin{aligned}\n> a &= b\n> \\end{aligned}$$",
                "> $$\n> \\begin{aligned}\n> a &= b\n> \\end{aligned}\n> $$",
            ),
            (
                "\\[\\begin{aligned}\na &= b\n\\end{aligned}\\]",
                "$$\n\\begin{aligned}\na &= b\n\\end{aligned}\n$$",
            ),
            (
                "$$\\begin{aligned}\r\na &= b\r\n\\end{aligned}$$",
                "$$\r\n\\begin{aligned}\r\na &= b\r\n\\end{aligned}\r\n$$",
            ),
            (
                "搜 $connection 的所有写者，再搜 $session 的读者",
                "搜 \\$connection 的所有写者，再搜 \\$session 的读者",
            ),
            ("$x = 变量$ 与 $y$", "\\$x = 变量\\$ 与 $y$"),
            // That app leaves the second sign, which looks the same.
            ("值 $foo（bar）$ 已确认", "值 \\$foo（bar）\\$ 已确认"),
            // It has these in the line, and they are on their own here.
            ("$$x^2 + y^2 = r^2$$", "$$\nx^2 + y^2 = r^2\n$$"),
            ("[/math]a+b[/math]", "$$\na+b\n$$"),
        ];
        cases.iter().for_each(|(text, expected)| assert_eq!(prepared(text), *expected, "{text}"));
    }

    #[test]
    fn a_formula_on_its_own_keeps_its_place() {
        assert_eq!(prepared("1. $$x$$\n2. b"), "1. $$\n   x\n   $$\n2. b");
        assert_eq!(prepared("\\[\nx\n\\]\nText"), "$$\nx\n$$\nText");
        // An end that is still missing.
        for text in ["\\[\nx = 1", "$$\nx", "\\(x", "$x", "$$\\begin{aligned}\na &= b", "a \\[x ="] {
            assert_eq!(prepared(text), text);
        }
        // Another paragraph isn't a part of it.
        assert_eq!(prepared("$$ is a sign\n\nand $$"), "$$ is a sign\n\nand $$");
    }

    #[test]
    fn code_has_no_formulas() {
        let texts = [
            "`$x$` and ``$y$ ` $z$``",
            "```sh\necho $HOME $USER\n```",
            "> ```\n> $x$ and $5\n> ```",
            "Code:\n\n    $a and $b\n\n    \\[x = 1\\]",
            "~~~\n\\(x\\)\n~~~",
            "`echo $HOME` and `$USER`",
        ];
        texts.iter().for_each(|text| assert_eq!(prepared(text), *text));
        assert_eq!(prepared("- a\n\n    \\(x\\)"), "- a\n\n    $x$");
    }

    #[test]
    fn lists_what_is_drawn() {
        let text = "$x$ or `$y$`, \\(z\\) and $$a$$, $5\n\\[\nb = 1\n\\]\n```mermaid\npie\n\"A\": 1\n```\n~~~latex\nc\n~~~\n```sh\n$d$\n```";
        let found = super::prepared(text).found;
        let sources = found.iter().map(|(kind, source)| (*kind, source.trim())).collect::<Vec<_>>();
        let expected = [
            (Kind::Diagram, "pie\n\"A\": 1"),
            (Kind::Formula, "c"),
            (Kind::Inline, "x"),
            (Kind::Inline, "z"),
            (Kind::Inline, "a"),
            (Kind::Formula, "b = 1"),
        ];
        assert_eq!(sources, expected);
        // Hermes still writes them.
        for text in ["```mermaid\npie", "```mermaid\npie\n``", "\\[\nb = 1", "$x"] {
            assert!(super::prepared(text).found.is_empty(), "{text}");
        }
    }

    proptest! {
        #[test]
        fn nothing_of_the_text_is_lost(text in random::text(&[
            "$", "$$", "\\$", "\\(", "\\)", "\\[", "\\]", "\\\\(", "[/math]", "[/inline]", "$5", "$x$", "US$ 3", "> ", "- ", "1. ",
            "    ", "~~~", "https://example.com/$a",
        ])) {
            // Only the signs around a formula and before a dollar may differ.
            let bare = |text: &str| {
                // The tags go last, since a sign can share a bracket with one.
                let text = random::letters(text).replace(['\\', '$', '(', ')', '[', ']', '>'], "");
                text.replace("/math", "").replace("/inline", "")
            };
            prop_assert_eq!(bare(&prepared(&text)), bare(&text));
        }
    }
}
