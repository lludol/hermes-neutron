//! Colors code in a thread of its own. The library would do it while a frame is drawn, where some blocks
//! take as long as several frames.

use crate::refs;
use gpui::{App, Entity, Global, HighlightStyle, SharedString, WeakEntity};
use gpui_kit::{
    base::{
        TextViewState,
        input::{Rope, RopeExt},
        text::CodeBlock,
    },
    component::{
        ActiveTheme,
        highlighter::{HighlightTheme, SyntaxHighlighter},
    },
};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use tree_sitter::{InputEdit, Point};

/// How long a frame waits for the colors of new code. Most code takes less, and so never shows up without
/// its colors.
const PATIENCE: Duration = Duration::from_millis(2);

/// How many blocks of code keep their colors.
const MAX_KNOWN: usize = 1000;

type Styles = Vec<(Range<usize>, HighlightStyle)>;
type Painter = dyn Fn(&CodeBlock) -> Styles + Send + Sync;

#[derive(Clone)]
struct Code {
    language: SharedString,
    text: SharedString,
    theme: Arc<HighlightTheme>,
}

impl Code {
    fn is_like(&self, other: &Self) -> bool {
        self.language == other.language && Arc::ptr_eq(&self.theme, &other.theme)
    }

    /// Whether `other` is this code with more text at its end.
    fn grows_to(&self, other: &Self) -> bool {
        self.is_like(other) && !self.text.is_empty() && other.text.starts_with(self.text.as_ref())
    }
}

/// Code that is being drawn.
struct Job {
    code: Code,
    /// It was drawn without its colors, so it has to be drawn again.
    is_late: Arc<AtomicBool>,
    target: Arc<Target>,
}

struct Target {
    view: WeakEntity<TextViewState>,
    is_outdated: AtomicBool,
}

#[derive(Default)]
struct Work {
    urgent: VecDeque<Job>,
    /// Code that may be drawn soon.
    early: VecDeque<Code>,
    /// The thread works on an urgent job.
    is_busy: bool,
    /// Finished code, the latest last.
    known: VecDeque<(Code, Styles)>,
}

impl Work {
    fn styles(&self, code: &Code) -> Option<&Styles> {
        let mut known = self.known.iter().rev();
        known.find(|(it, _)| it.is_like(code) && it.text == code.text).map(|(_, styles)| styles)
    }

    /// The colors of the code when it was shorter.
    fn earlier_styles(&self, code: &Code) -> Option<&Styles> {
        self.known.iter().rev().find(|(it, _)| it.grows_to(code)).map(|(_, styles)| styles)
    }

    fn add(&mut self, code: Code, styles: Styles) {
        // Code that Hermes is writing comes again with every word.
        if self.known.back().is_some_and(|(last, _)| last.grows_to(&code)) {
            self.known.pop_back();
        }
        self.known.push_back((code, styles));
        if self.known.len() > MAX_KNOWN {
            self.known.pop_front();
        }
    }
}

#[derive(Default)]
struct Shared {
    work: Mutex<Work>,
    added: Condvar,
    finished: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The colors of code, or those of its known start if they take too long. `target` is then drawn again.
    fn paint(&self, code: Code, target: &Arc<Target>) -> Styles {
        let mut work = self.lock();
        if let Some(styles) = work.styles(&code) {
            return styles.clone();
        }
        // One slow block must not make the frame wait for all others too.
        let can_wait = work.urgent.is_empty() && !work.is_busy;
        let is_late = Arc::new(AtomicBool::new(false));
        work.urgent.push_back(Job { code: code.clone(), is_late: is_late.clone(), target: target.clone() });
        self.added.notify_one();
        if can_wait {
            let is_missing = |work: &mut Work| work.styles(&code).is_none();
            let waited = self.finished.wait_timeout_while(work, PATIENCE, is_missing);
            work = waited.unwrap_or_else(PoisonError::into_inner).0;
            if let Some(styles) = work.styles(&code) {
                return styles.clone();
            }
        }
        is_late.store(true, Ordering::Relaxed);
        work.earlier_styles(&code).cloned().unwrap_or_default()
    }

    /// Colors code forever. `redraw` gets the views that were drawn without their colors.
    fn run(&self, redraw: impl Fn(WeakEntity<TextViewState>)) {
        let mut highlighters = HashMap::new();
        loop {
            let has_nothing = |work: &mut Work| work.urgent.is_empty() && work.early.is_empty();
            let mut work =
                self.added.wait_while(self.lock(), has_nothing).unwrap_or_else(PoisonError::into_inner);
            let job = work.urgent.pop_front();
            work.is_busy = job.is_some();
            let code = job.as_ref().map(|job| job.code.clone()).or_else(|| work.early.pop_front());
            let Some(code) = code.filter(|code| work.styles(code).is_none()) else {
                Self::finish(&mut work, job, &redraw);
                continue;
            };
            drop(work);
            let styles = styles(&mut highlighters, &code);
            let mut work = self.lock();
            work.add(code, styles);
            Self::finish(&mut work, job, &redraw);
            self.finished.notify_all();
        }
    }

    fn finish(work: &mut Work, job: Option<Job>, redraw: &impl Fn(WeakEntity<TextViewState>)) {
        work.is_busy = false;
        if let Some(job) = job.filter(|job| job.is_late.load(Ordering::Relaxed)) {
            job.target.is_outdated.store(true, Ordering::Relaxed);
            redraw(job.target.view.clone());
        }
    }
}

/// Does what the library does, whose highlighters are fastest when they go from one text to the next.
fn styles(highlighters: &mut HashMap<SharedString, SyntaxHighlighter>, code: &Code) -> Styles {
    let highlighter = highlighters
        .entry(code.language.clone())
        .or_insert_with(|| SyntaxHighlighter::new(code.language.as_ref()));
    let old_length = highlighter.text().len();
    let text = Rope::from_str(&code.text);
    let end = |text: &Rope| {
        let end = text.offset_to_point(text.len());
        Point::new(end.row, end.column)
    };
    let edit = InputEdit {
        start_byte: 0,
        old_end_byte: old_length,
        new_end_byte: text.len(),
        start_position: Point::new(0, 0),
        old_end_position: end(highlighter.text()),
        new_end_position: end(&text),
    };
    highlighter.update(Some(edit), &text, None);
    highlighter.styles(&(0..text.len()), code.theme.as_ref())
}

struct Highlighting(Arc<Shared>);

impl Global for Highlighting {}

pub fn init(cx: &mut App) {
    let shared = Arc::new(Shared::default());
    let (sender, outdated) = async_channel::unbounded::<WeakEntity<TextViewState>>();
    let worker = shared.clone();
    thread::spawn(move || worker.run(|view| _ = sender.try_send(view)));
    cx.set_global(Highlighting(shared));
    cx.spawn(async move |cx| {
        while let Ok(view) = outdated.recv().await {
            view.update(cx, |_, cx| cx.notify()).ok();
        }
    })
    .detach();
}

/// Colors the code of a text that may be drawn soon.
pub fn prepare(text: &str, cx: &App) {
    let blocks = refs::code_blocks(text);
    if blocks.is_empty() {
        return;
    }
    let shared = &cx.global::<Highlighting>().0;
    let theme = &cx.theme().highlight_theme;
    let codes = blocks.into_iter().map(|(language, text)| Code {
        language: language.into(),
        text: text.into(),
        theme: theme.clone(),
    });
    shared.lock().early.extend(codes);
    shared.added.notify_one();
}

/// Colors the code of one text view.
pub struct Colors {
    target: Arc<Target>,
    painter: RefCell<Option<(Arc<HighlightTheme>, Arc<Painter>)>>,
}

impl Colors {
    pub fn new(view: &Entity<TextViewState>) -> Self {
        let target = Target { view: view.downgrade(), is_outdated: AtomicBool::new(false) };
        Self { target: Arc::new(target), painter: RefCell::default() }
    }

    /// The view asks a painter only once for each code, so it gets a new one when there are other colors.
    pub fn painter(&self, cx: &App) -> Arc<Painter> {
        let theme = &cx.theme().highlight_theme;
        let is_outdated = self.target.is_outdated.swap(false, Ordering::Relaxed);
        let mut current = self.painter.borrow_mut();
        if let Some((for_theme, painter)) = current.as_ref()
            && !is_outdated
            && Arc::ptr_eq(for_theme, theme)
        {
            return painter.clone();
        }
        let (shared, target) = (cx.global::<Highlighting>().0.clone(), self.target.clone());
        let code_theme = theme.clone();
        let painter: Arc<Painter> = Arc::new(move |block| {
            let Some(language) = block.lang() else { return Vec::new() };
            shared.paint(Code { language, text: block.code(), theme: code_theme.clone() }, &target)
        });
        *current = Some((theme.clone(), painter.clone()));
        painter
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn code(text: &str, theme: &Arc<HighlightTheme>) -> Code {
        Code { language: "rust".into(), text: text.to_owned().into(), theme: theme.clone() }
    }

    fn target() -> Arc<Target> {
        Arc::new(Target { view: WeakEntity::new_invalid(), is_outdated: AtomicBool::new(false) })
    }

    #[test]
    fn late_code_is_drawn_again_with_its_colors() {
        let theme = HighlightTheme::default_light();
        let (shared, target) = (Arc::new(Shared::default()), target());
        // Nobody works yet, so the wait is in vain.
        let main = code("fn main() {}", &theme);
        assert!(shared.paint(main.clone(), &target).is_empty());
        assert!(!target.is_outdated.load(Ordering::Relaxed));
        let (sender, redrawn) = mpsc::channel();
        let worker = shared.clone();
        thread::spawn(move || worker.run(|_| sender.send(()).unwrap()));
        redrawn.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(target.is_outdated.load(Ordering::Relaxed));
        let styles = shared.paint(main, &target);
        assert!(styles.iter().any(|(range, style)| *range == (0..2) && style.color.is_some()), "{styles:?}");
    }

    #[test]
    fn growing_code_keeps_the_colors_of_its_start() {
        let theme = HighlightTheme::default_light();
        let mut work = Work::default();
        let styles = |end| vec![(0..end, HighlightStyle::default())];
        work.add(code("let a", &theme), styles(5));
        let longer = code("let a = 1;", &theme);
        assert_eq!(work.earlier_styles(&longer), Some(&styles(5)));
        assert_eq!(work.styles(&longer), None);
        work.add(longer.clone(), styles(10));
        assert_eq!((work.known.len(), work.styles(&longer)), (1, Some(&styles(10))));
        assert_eq!(work.earlier_styles(&code("let b", &theme)), None);
        assert_eq!(work.styles(&code("let a = 1;", &HighlightTheme::default_dark())), None);
    }
}
