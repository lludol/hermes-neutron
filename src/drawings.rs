//! Draws the Mermaid diagrams, the formulas and the note boxes in the answers of Hermes.
//!
//! GPUI Kit formats an answer, and asks here for each block of code and each formula. It gets a drawing for it once
//! there is one. Until then, and if it can't be drawn, the source is shown as any other code or text.

mod draw;
mod fonts;
mod formula;
mod picture;
mod worker;

use crate::theme::{Theme, link_tooltip};
use draw::{Kind, Look};
pub use formula::formula_end;
use gpui::{App, Div, FontWeight, Global, Hsla, Pixels, SharedString, Window, div, prelude::*, rems};
use gpui_kit::{
    base::{
        TextView,
        text::{
            InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownParseContext,
            MarkdownPlugin, markdown_ast::Node,
        },
    },
    component::{ActiveTheme, Icon, IconName, Sizable},
};
use picture::Picture;
pub use picture::code_button;
use std::{
    cell::{Cell, RefCell},
    sync::{Arc, Mutex, PoisonError},
    thread,
};
use worker::{Drawing, Shared, Verdict};

struct Drawings(Arc<Shared>);

impl Global for Drawings {}

thread_local! {
    /// How wide the text is that is laid out.
    static COLUMN: Cell<Option<Pixels>> = const { Cell::new(None) };
}

pub fn init(cx: &mut App) {
    let shared = Arc::new(Shared::default());
    let (sender, finished) = async_channel::unbounded();
    for is_formulas in [false, true] {
        let (shared, sender) = (shared.clone(), sender.clone());
        thread::spawn(move || shared.run(is_formulas, || _ = sender.try_send(())));
    }
    cx.set_global(Drawings(shared.clone()));
    cx.spawn(async move |cx| {
        while finished.recv().await.is_ok() {
            while finished.try_recv().is_ok() {}
            cx.update(|cx| {
                shared.take_dropped().into_iter().for_each(|image| cx.drop_image(image, None));
                // Any view can show it, and at another height.
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// Says how wide the text is that is laid out next. A formula in a line doesn't learn that from GPUI Kit.
pub fn set_column(width: Pixels) {
    COLUMN.set(Some(width));
}

fn look(kind: Kind, theme: Theme, font: SharedString) -> Look {
    match kind {
        Kind::Diagram => Look::Diagram { theme: Box::new(theme), font },
        _ => Look::Formula(theme.text),
    }
}

/// Drawings, and whether each was there when the text was formatted.
type Seen = Vec<(Arc<Drawing>, bool)>;

/// The drawings of one text.
#[derive(Default)]
pub struct Drawn {
    /// What was in the text when it was formatted, and whether it got its drawing.
    seen: Arc<Mutex<Seen>>,
    extensions: RefCell<Option<MarkdownExtensions>>,
    revision: Cell<u64>,
    /// What the text needs before it is shown for the first time.
    awaited: RefCell<Vec<Arc<Drawing>>>,
}

impl Drawn {
    /// Starts with the drawings of a text, and returns it as GPUI Kit has to get it.
    pub fn prepare(&self, text: &str, cx: &App) -> String {
        let formula::Prepared { text, found } = formula::prepared(text);
        let shared = &cx.global::<Drawings>().0;
        let (theme, font) = (Theme::of(cx), &cx.theme().font_family);
        let found = found.into_iter().map(|(kind, source)| {
            let drawing = shared.drawing(kind, &source);
            shared.ask(&drawing, look(kind, theme, font.clone()), None);
            drawing
        });
        *self.awaited.borrow_mut() = found.collect();
        text.into_owned()
    }

    /// Whether some of it isn't drawn yet.
    pub fn is_waiting(&self) -> bool {
        self.awaited.borrow().iter().any(|it| it.verdict() == Verdict::Waiting)
    }

    /// What GPUI Kit needs to draw them. The text is formatted again only if one of them changed.
    pub fn extensions(&self, cx: &App) -> MarkdownExtensions {
        let mut has_changed = false;
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        for (drawing, was_shown) in seen.iter_mut() {
            let is_shown = drawing.is_shown();
            has_changed |= is_shown != std::mem::replace(was_shown, is_shown);
        }
        drop(seen);
        let mut current = self.extensions.borrow_mut();
        match current.as_ref() {
            Some(extensions) if !has_changed => return extensions.clone(),
            _ => self.revision.set(self.revision.get() + 1),
        }
        let find = |is_block| Find {
            is_block,
            shared: cx.global::<Drawings>().0.clone(),
            look: (Theme::of(cx), cx.theme().font_family.clone()),
            seen: self.seen.clone(),
        };
        let extensions = NOTES.into_iter().fold(MarkdownExtensions::default(), |extensions, note| {
            extensions.block_surface(note.name, move |_, cx| note.container(Theme::of(cx)))
        });
        let extensions =
            extensions.plugin(find(true)).plugin(find(false)).parser_revision(self.revision.get());
        current.insert(extensions).clone()
    }
}

/// Draws a text that has no state of its own, with its drawings.
pub fn markdown(id: SharedString, text: &str, window: &mut Window, cx: &mut App) -> TextView {
    let drawn =
        window.use_keyed_state(SharedString::from(format!("{id}-drawn")), cx, |_, _| Drawn::default());
    let drawn = drawn.read(cx);
    let (text, extensions) = (drawn.prepare(text, cx), drawn.extensions(cx));
    TextView::markdown(id, text).markdown_extensions(extensions).link_tooltip(link_tooltip)
}

/// Finds the blocks, or the formulas in the lines, that have a drawing.
struct Find {
    is_block: bool,
    shared: Arc<Shared>,
    look: (Theme, SharedString),
    seen: Arc<Mutex<Seen>>,
}

impl Find {
    fn found(&self, node: &Node, cx: &MarkdownParseContext) -> Option<(Kind, String)> {
        let source = cx.node_source(node)?;
        match node {
            Node::Code(code) if self.is_block => {
                let kind = kind_of(code.lang.as_deref()?)?;
                is_closed(source, &["```", "~~~"]).then(|| (kind, code.value.clone()))
            }
            Node::Math(math) if self.is_block => {
                is_closed(source, &["$$"]).then(|| (Kind::Formula, math.value.clone()))
            }
            Node::InlineMath(math) if !self.is_block => {
                // The signs can also be in an address.
                let start = node.position()?.start.offset;
                let word = cx.source().get(..start)?.rsplit(char::is_whitespace).next()?;
                (!word.contains("://")).then(|| (Kind::Inline, math.value.clone()))
            }
            _ => None,
        }
    }
}

/// The languages that are drawn.
fn kind_of(language: &str) -> Option<Kind> {
    match language.to_ascii_lowercase().as_str() {
        "mermaid" => Some(Kind::Diagram),
        "math" | "latex" => Some(Kind::Formula),
        _ => None,
    }
}

/// Whether a block has its last line. Hermes may still write it.
fn is_closed(source: &str, marks: &[&str]) -> bool {
    let mut lines = source.trim_end().lines();
    let first = lines.next();
    let last = lines.next_back().map(|line| line.trim_start_matches([' ', '\t', '>']));
    first.is_some() && last.is_some_and(|last| marks.iter().any(|mark| last.starts_with(mark)))
}

impl MarkdownPlugin for Find {
    fn is_block(&self) -> bool {
        self.is_block
    }

    fn name(&self) -> &str {
        if self.is_block { "drawing" } else { "formula" }
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let (kind, source) = self.found(node, cx)?;
        let drawing = self.shared.drawing(kind, &source);
        let is_shown = drawing.is_shown();
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        match seen.iter_mut().find(|(it, _)| Arc::ptr_eq(it, &drawing)) {
            Some((_, was_shown)) => *was_shown = is_shown,
            None => seen.push((drawing.clone(), is_shown)),
        }
        drop(seen);
        if !is_shown {
            let (theme, font) = self.look.clone();
            self.shared.ask(&drawing, look(kind, theme, font), None);
            return None;
        }
        let source = cx.node_source(node)?.to_owned();
        // The search finds it by its source, and a selection copies that.
        let text = if kind == Kind::Diagram { drawing.source.to_string() } else { source.clone() };
        Some(MarkdownNode::new(self.name().to_owned(), drawing).text(text).markdown(source))
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(drawing) = node.data::<Arc<Drawing>>() else { return div() };
        let place = node.source_range().map_or(0, |range| range.start);
        match drawing.kind {
            Kind::Diagram => picture::diagram(drawing, place, window, cx),
            _ => picture::formula(drawing, place, window, cx),
        }
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        let drawing = node.data::<Arc<Drawing>>()?;
        let Verdict::Drawn(size) = drawing.verdict() else { return None };
        let look = Look::Formula(InlineRenderContext::text_style(context).color);
        // One that is wider than the text gets smaller.
        let width = context.font_size() * size.width;
        let share = COLUMN.get().map_or(1., |column| (column / width).min(1.));
        let text_size = context.font_size() * share;
        let picture = Picture::new(drawing.clone(), look, text_size).in_line();
        Some(InlineElement::new(picture).with_baseline(text_size * size.baseline))
    }
}

/// A quote that starts with `[!NOTE]` or one of these names.
#[derive(Clone, Copy)]
struct Note {
    name: &'static str,
    title: &'static str,
    icon: fn() -> Icon,
    color: fn(Theme) -> Hsla,
}

const NOTES: [Note; 5] = [
    Note { name: "note", title: "Note", icon: || Icon::new(IconName::Info), color: |theme| theme.accent },
    Note {
        name: "tip",
        title: "Tip",
        icon: || Icon::default().data(include_bytes!("../assets/lightbulb.svg")),
        color: |theme| theme.success,
    },
    Note {
        name: "important",
        title: "Important",
        icon: || Icon::default().data(include_bytes!("../assets/message-square-warning.svg")),
        color: |theme| theme.code,
    },
    Note {
        name: "warning",
        title: "Warning",
        icon: || Icon::new(IconName::TriangleAlert),
        color: |theme| theme.warning,
    },
    Note {
        name: "caution",
        title: "Caution",
        icon: || Icon::default().data(include_bytes!("../assets/octagon-alert.svg")),
        color: |theme| theme.error,
    },
];

impl Note {
    /// The box, to which GPUI Kit adds what is in the quote.
    fn container(self, theme: Theme) -> Div {
        let color = (self.color)(theme);
        let line = div().absolute().left_0().top_0().bottom_0().w(rems(0.1875)).bg(color);
        let icon = crate::theme::icon_slot().child((self.icon)().xsmall().text_color(color));
        let title = div().font_weight(FontWeight::SEMIBOLD).text_color(color).child(self.title);
        div()
            .relative()
            .overflow_hidden()
            .rounded_md()
            .bg(theme.panel)
            .p_3()
            .pl_4()
            .child(line)
            .child(div().flex().gap_2().pb_1().child(icon).child(title))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_the_five_boxes() {
        assert_eq!(NOTES.map(|note| note.name), ["note", "tip", "important", "warning", "caution"]);
        assert!(NOTES.iter().all(|note| note.title.to_ascii_lowercase() == note.name));
    }

    #[test]
    fn knows_what_is_drawn() {
        assert!(kind_of("mermaid") == Some(Kind::Diagram) && kind_of("Mermaid") == Some(Kind::Diagram));
        assert!(kind_of("math") == Some(Kind::Formula) && kind_of("latex") == Some(Kind::Formula));
        assert!(["", "rust", "tex", "text"].into_iter().all(|language| kind_of(language).is_none()));
    }

    #[test]
    fn an_unfinished_block_is_not_drawn() {
        let code = |source: &str| is_closed(source, &["```", "~~~"]);
        assert!(code("```mermaid\nflowchart TD\n  A --> B\n```"));
        assert!(code("~~~mermaid\npie\n~~~\n"));
        assert!(code("> ```mermaid\n> pie\n> ```") && code("```mermaid\n  pie\n  ```"));
        let unfinished = ["", "```", "```mermaid", "```mermaid\n", "```mermaid\npie", "```mermaid\npie\n``"];
        assert!(unfinished.into_iter().all(|source| !code(source)));

        let formula = |source: &str| is_closed(source, &["$$"]);
        assert!(formula("$$\nx\n$$") && !formula("$$\nx") && !formula("$$\nx\n$"));
    }
}
