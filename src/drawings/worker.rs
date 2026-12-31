//! Makes drawings in threads of their own, once for each source and look, and keeps the last ones.

use super::{
    draw::{Kind, Look, Shape, Size},
    fonts::Fonts,
};
use gpui::{RenderImage, SharedString};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

/// How long a drawing takes at most. The first one also looks for fonts.
const PATIENCE: Duration = Duration::from_secs(3);

/// How many threads may go on without an end. A library can't be stopped, so nothing is drawn any more after that.
const MAX_LOST: usize = 3;

/// The libraries call themselves for each level of a source. The memory is only taken once it is used.
pub const STACK: usize = 64 << 20;

/// How many sources are known, and how many bytes all pictures take. What is in view stays, even if it is more.
const MAX_KNOWN: usize = 1000;
const MAX_BYTES: usize = 160 << 20;

/// How many looks of one drawing are kept: another theme, another width, and the large view.
const MAX_LOOKS: usize = 4;

/// What became of a source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    Waiting,
    Drawn(Size),
    Failed,
}

struct Picture {
    look: Look,
    /// In pixels of the screen.
    width: u32,
    image: Arc<RenderImage>,
    used: u64,
}

struct State {
    verdict: Verdict,
    shows_code: bool,
    shapes: VecDeque<(Look, Shape)>,
    pictures: Vec<Picture>,
    /// What the threads have to do for it.
    asked: Vec<(Look, Option<u32>)>,
}

/// A source, and what was drawn of it.
pub struct Drawing {
    pub kind: Kind,
    pub source: SharedString,
    state: Mutex<State>,
}

impl Drawing {
    fn new(kind: Kind, source: SharedString) -> Self {
        let state = State {
            verdict: Verdict::Waiting,
            shows_code: false,
            shapes: VecDeque::new(),
            pictures: Vec::new(),
            asked: Vec::new(),
        };
        Self { kind, source, state: Mutex::new(state) }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn verdict(&self) -> Verdict {
        self.lock().verdict
    }

    /// Whether the drawing is shown, and not its source.
    pub fn is_shown(&self) -> bool {
        let state = self.lock();
        matches!(state.verdict, Verdict::Drawn(_)) && !state.shows_code
    }

    pub fn shows_code(&self) -> bool {
        self.lock().shows_code
    }

    pub fn show_code(&self, shows_code: bool) {
        self.lock().shows_code = shows_code;
    }

    /// The picture for this look, or the most similar one until there is the right one. `false` says that it isn't.
    pub fn picture(&self, look: &Look, width: u32, now: u64) -> Option<(Arc<RenderImage>, bool)> {
        let mut state = self.lock();
        let similar = |it: &&mut Picture| (it.look == *look, std::cmp::Reverse(it.width.abs_diff(width)));
        let best = state.pictures.iter_mut().max_by_key(similar)?;
        best.used = now;
        Some((best.image.clone(), best.look == *look && best.width == width))
    }
}

struct Job {
    drawing: Arc<Drawing>,
    look: Look,
    width: Option<u32>,
}

/// How many pixels the last diagram had for a size of the text, and for its width at most.
#[derive(Clone, Copy)]
struct Scale {
    unit: f32,
    column: f32,
}

#[derive(Default)]
struct Lane {
    jobs: Mutex<VecDeque<Job>>,
    added: Condvar,
}

/// The drawings, and what is to be done.
pub struct Shared {
    known: Mutex<HashMap<(Kind, SharedString), Arc<Drawing>>>,
    /// Diagrams and formulas, so that neither waits for the other.
    lanes: [Lane; 2],
    /// Pictures that GPUI can forget.
    dropped: Mutex<Vec<Arc<RenderImage>>>,
    bytes: AtomicUsize,
    /// Threads that didn't end in time.
    lost: Arc<AtomicUsize>,
    scale: Mutex<Scale>,
    clock: AtomicU64,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            known: Mutex::default(),
            lanes: Default::default(),
            dropped: Mutex::default(),
            bytes: AtomicUsize::new(0),
            lost: Arc::default(),
            scale: Mutex::new(Scale { unit: 14., column: 800. }),
            clock: AtomicU64::new(0),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Counts each use of a picture, to know which are the oldest.
    pub fn now(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed)
    }

    /// The next drawings likely get as much space as one that is shown.
    pub fn learn(&self, unit: f32, column: Option<f32>) {
        let mut scale = lock(&self.scale);
        *scale = Scale { unit, column: column.unwrap_or(scale.column) };
    }

    pub fn drawing(&self, kind: Kind, source: &str) -> Arc<Drawing> {
        let source = SharedString::from(source.trim().to_owned());
        let mut known = lock(&self.known);
        if let Some(drawing) = known.get(&(kind, source.clone())) {
            return drawing.clone();
        }
        if known.len() >= MAX_KNOWN {
            // Those that no text has any more.
            let mut gone = Vec::new();
            known.retain(|_, it| {
                let stays = Arc::strong_count(it) > 1;
                if !stays {
                    gone.append(&mut it.lock().pictures);
                }
                stays
            });
            self.drop_all(gone);
        }
        let drawing = Arc::new(Drawing::new(kind, source.clone()));
        known.insert((kind, source), drawing.clone());
        drawing
    }

    /// Has it drawn, unless it is already or can't be. Without a width, it gets the one that it will likely have.
    pub fn ask(&self, drawing: &Arc<Drawing>, look: Look, width: Option<u32>) {
        let mut state = drawing.lock();
        let is_known = width.is_none() && state.verdict != Verdict::Waiting;
        let is_asked =
            state.asked.iter().any(|(it, other)| *it == look && (width.is_none() || *other == width));
        if state.verdict == Verdict::Failed || is_known || is_asked {
            return;
        }
        state.asked.push((look.clone(), width));
        drop(state);
        let lane = &self.lanes[usize::from(drawing.kind != Kind::Diagram)];
        lock(&lane.jobs).push_back(Job { drawing: drawing.clone(), look, width });
        lane.added.notify_one();
    }

    /// The pictures that aren't needed any more.
    pub fn take_dropped(&self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut lock(&self.dropped))
    }

    /// Draws forever, and calls `finished` after each one.
    pub fn run(self: &Arc<Self>, is_formulas: bool, finished: impl Fn()) {
        let lane = &self.lanes[usize::from(is_formulas)];
        let mut fonts = Fonts::default();
        loop {
            let has_nothing = |jobs: &mut VecDeque<Job>| jobs.is_empty();
            let jobs = lane.added.wait_while(lock(&lane.jobs), has_nothing);
            let Some(job) = jobs.unwrap_or_else(PoisonError::into_inner).pop_front() else { continue };
            let (drawing, look, width) = (job.drawing.clone(), job.look.clone(), job.width);
            let result = self.make(job, std::mem::take(&mut fonts), PATIENCE);
            let done = result.map(|(done, used)| {
                fonts = used;
                done
            });
            self.keep(&drawing, look, width, done.flatten());
            finished();
        }
    }

    /// Works on it in a thread of its own, which can panic or never end. Then there is nothing.
    fn make(&self, job: Job, fonts: Fonts, patience: Duration) -> Option<(Option<Done>, Fonts)> {
        if self.lost.load(Ordering::Relaxed) >= MAX_LOST {
            return None;
        }
        let scale = *lock(&self.scale);
        let (sender, result) = mpsc::channel();
        let run = move || _ = sender.send(work(&job, scale, fonts));
        thread::Builder::new().name("drawing".into()).stack_size(STACK).spawn(run).ok()?;
        match result.recv_timeout(patience) {
            Ok(done) => Some(done),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => {
                self.lost.fetch_add(1, Ordering::Relaxed);
                let lost = self.lost.clone();
                // It counts until it ends after all.
                let wait = move || {
                    result.recv().ok();
                    lost.fetch_sub(1, Ordering::Relaxed);
                };
                thread::Builder::new().name("drawing-lost".into()).spawn(wait).ok();
                None
            }
        }
    }

    fn keep(&self, drawing: &Drawing, look: Look, width: Option<u32>, done: Option<Done>) {
        let mut state = drawing.lock();
        // One that was drawn once keeps what it has. It stays in `asked`, or each frame would ask for it again.
        if done.is_none() && state.verdict != Verdict::Waiting {
            return;
        }
        state.asked.retain(|it| *it != (look.clone(), width));
        let Some(Done { shape, width, image }) = done else {
            state.verdict = Verdict::Failed;
            return;
        };
        state.verdict = Verdict::Drawn(shape.size);
        if !state.shapes.iter().any(|(it, _)| *it == look) {
            state.shapes.push_back((look.clone(), shape));
            if state.shapes.len() > 2 {
                state.shapes.pop_front();
            }
        }
        let mut gone = Vec::new();
        let old = state.pictures.iter().position(|it| it.look == look && it.width == width);
        gone.extend(old.map(|index| state.pictures.swap_remove(index)));
        self.bytes.fetch_add(bytes(&image), Ordering::Relaxed);
        state.pictures.push(Picture { look, width, image, used: self.now() });
        if state.pictures.len() > MAX_LOOKS {
            let oldest = (0..state.pictures.len()).min_by_key(|index| state.pictures[*index].used);
            gone.extend(oldest.map(|index| state.pictures.swap_remove(index)));
        }
        drop(state);
        self.drop_all(gone);
        self.shrink(MAX_BYTES);
    }

    fn drop_all(&self, pictures: Vec<Picture>) {
        let size = pictures.iter().map(|it| bytes(&it.image)).sum();
        self.bytes.fetch_sub(size, Ordering::Relaxed);
        lock(&self.dropped).extend(pictures.into_iter().map(|it| it.image));
    }

    /// Forgets the pictures that weren't drawn for the longest time.
    fn shrink(&self, most: usize) {
        if self.bytes.load(Ordering::Relaxed) <= most {
            return;
        }
        let known = lock(&self.known).values().cloned().collect::<Vec<_>>();
        let mut ages = Vec::new();
        for drawing in &known {
            ages.extend(drawing.lock().pictures.iter().map(|it| (it.used, bytes(&it.image))));
        }
        ages.sort_unstable();
        // The newest is the one that was just made.
        ages.pop();
        let mut left = self.bytes.load(Ordering::Relaxed);
        let mut old = HashSet::new();
        for (used, size) in ages {
            // Some more, so that it isn't done for each one.
            if left <= most / 4 * 3 {
                break;
            }
            left = left.saturating_sub(size);
            old.insert(used);
        }
        for drawing in known {
            let mut state = drawing.lock();
            let (gone, stay) =
                std::mem::take(&mut state.pictures).into_iter().partition(|it| old.contains(&it.used));
            state.pictures = stay;
            drop(state);
            self.drop_all(gone);
        }
    }
}

fn bytes(image: &RenderImage) -> usize {
    image.as_bytes(0).map_or(0, <[u8]>::len)
}

struct Done {
    shape: Shape,
    width: u32,
    image: Arc<RenderImage>,
}

fn work(job: &Job, scale: Scale, mut fonts: Fonts) -> (Option<Done>, Fonts) {
    let known = job.drawing.lock().shapes.iter().find(|(look, _)| *look == job.look).map(|it| it.1.clone());
    let make = |fonts: &mut Fonts| {
        let shape = match known {
            Some(shape) => shape,
            None => Shape::new(job.drawing.kind, &job.drawing.source, &job.look, fonts)?,
        };
        let likely = || (shape.size.width * scale.unit).min(scale.column).round().max(1.) as u32;
        let width = job.width.unwrap_or_else(likely);
        let image = shape.picture(width as f32)?;
        anyhow::Ok(Done { shape, width, image })
    };
    (make(&mut fonts).ok(), fonts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Palette;
    use std::time::Instant;

    fn look(is_dark: bool) -> Look {
        Look::Formula(Palette::Ink.theme(is_dark).text)
    }

    fn start() -> (Arc<Shared>, mpsc::Receiver<()>) {
        let shared = Arc::new(Shared::default());
        let (sender, finished) = mpsc::channel();
        for is_formulas in [false, true] {
            let (shared, sender) = (shared.clone(), sender.clone());
            thread::spawn(move || shared.run(is_formulas, || _ = sender.send(())));
        }
        (shared, finished)
    }

    fn wait(finished: &mpsc::Receiver<()>) {
        finished.recv_timeout(Duration::from_secs(20)).unwrap();
    }

    #[test]
    fn draws_once_for_each_look() {
        let (shared, finished) = start();
        let formula = shared.drawing(Kind::Formula, "x^2");
        assert_eq!(formula.verdict(), Verdict::Waiting);
        shared.ask(&formula, look(true), None);
        wait(&finished);
        let Verdict::Drawn(size) = formula.verdict() else { panic!("not drawn") };
        assert!(size.width > 0.5 && size.baseline < size.height && formula.is_shown());
        // The same text has the same drawing, and isn't drawn again.
        let again = shared.drawing(Kind::Formula, " x^2\n");
        assert!(Arc::ptr_eq(&again, &formula));
        shared.ask(&again, look(true), None);
        assert!(formula.lock().asked.is_empty());
        let (dark, _) = formula.picture(&look(true), 1, 0).unwrap();
        // Another look has the old picture until its own is there.
        let (old, is_right) = formula.picture(&look(false), 1, 0).unwrap();
        assert!(Arc::ptr_eq(&dark, &old) && !is_right);
        shared.ask(&formula, look(false), Some(50));
        wait(&finished);
        let (light, is_right) = formula.picture(&look(false), 50, 0).unwrap();
        assert!(!Arc::ptr_eq(&dark, &light) && is_right);
        assert_eq!(light.size(0).width.0, 50);
        formula.show_code(true);
        assert!(!formula.is_shown());
    }

    #[test]
    fn what_fails_is_remembered() {
        let (shared, finished) = start();
        let broken = shared.drawing(Kind::Formula, "\\frac{a}{");
        shared.ask(&broken, look(true), None);
        wait(&finished);
        assert_eq!(broken.verdict(), Verdict::Failed);
        shared.ask(&broken, look(true), None);
        shared.ask(&broken, look(false), Some(10));
        assert!(broken.lock().asked.is_empty() && !broken.is_shown());
        // The thread goes on with the next.
        let formula = shared.drawing(Kind::Inline, "y");
        shared.ask(&formula, look(true), None);
        wait(&finished);
        assert!(formula.is_shown());
    }

    #[test]
    fn another_width_that_fails_is_not_asked_for_again() {
        let shared = Shared::default();
        let formula = shared.drawing(Kind::Formula, "x");
        let done = |width| {
            let job = Job { drawing: formula.clone(), look: look(true), width: Some(width) };
            work(&job, *lock(&shared.scale), Fonts::default()).0
        };
        let ask = |width| {
            shared.ask(&formula, look(true), Some(width));
            std::mem::take(&mut *lock(&shared.lanes[1].jobs)).len()
        };
        assert_eq!(ask(10), 1);
        shared.keep(&formula, look(true), Some(10), done(10));
        assert_eq!(ask(20), 1);
        shared.keep(&formula, look(true), Some(20), None);
        assert_eq!(ask(20), 0);
        // The picture that is there stays, and another width has its own try.
        assert!(formula.is_shown() && formula.picture(&look(true), 20, 0).is_some());
        assert_eq!(ask(30), 1);
    }

    #[test]
    fn what_takes_too_long_is_left_alone() {
        let shared = Shared::default();
        let job = || Job { drawing: shared.drawing(Kind::Formula, "x"), look: look(true), width: None };
        assert!(shared.make(job(), Fonts::default(), Duration::ZERO).is_none());
        // The thread ends after all, and doesn't count any more.
        let start = Instant::now();
        while shared.lost.load(Ordering::Relaxed) > 0 {
            assert!(start.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(1));
        }
        shared.lost.store(MAX_LOST, Ordering::Relaxed);
        assert!(shared.make(job(), Fonts::default(), PATIENCE).is_none());
    }

    #[test]
    fn the_memory_has_a_limit() {
        let shared = Shared::default();
        let make = |source: &str, width| {
            let drawing = shared.drawing(Kind::Formula, source);
            let job = Job { drawing: drawing.clone(), look: look(true), width: Some(width) };
            let done = work(&job, *lock(&shared.scale), Fonts::default()).0;
            assert!(done.is_some());
            shared.keep(&drawing, look(true), Some(width), done);
            drawing
        };
        let first = make("a", 10);
        // Of one drawing, only the last few widths are kept.
        (11..30).for_each(|width| _ = make("a", width));
        assert_eq!(first.lock().pictures.len(), MAX_LOOKS);
        let second = make("b", 40);
        first.picture(&look(true), 29, shared.now());
        let all = |drawing: &Drawing| drawing.lock().pictures.iter().map(|it| it.width).collect::<Vec<_>>();
        shared.shrink(shared.bytes.load(Ordering::Relaxed) - 1);
        assert!(all(&first).contains(&29) && all(&first).len() < MAX_LOOKS, "{:?}", all(&first));
        shared.shrink(0);
        assert_eq!((all(&first).len(), all(&second).len()), (1, 0));
        let left = bytes(&first.lock().pictures[0].image);
        assert_eq!(shared.bytes.load(Ordering::Relaxed), left);
        assert!(!shared.take_dropped().is_empty() && first.is_shown());
        // Sources that no text has any more go too.
        drop(first);
        (0..MAX_KNOWN).for_each(|index| _ = shared.drawing(Kind::Inline, &index.to_string()));
        assert!(lock(&shared.known).len() < 10);
    }
}
