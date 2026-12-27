//! A download that the user waits for: how far it is, how long it still takes, and what is left when it ends
//! too early, which is nothing.

use anyhow::{Context, Error, Result, anyhow, bail};
use std::{
    collections::VecDeque,
    fmt::Display,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

/// A shorter download shows only that it runs, in seconds.
const QUIET: f64 = 0.5;

/// How long the speed is measured, at least and at most, in seconds.
const MEASURE: std::ops::RangeInclusive<f64> = 2.0..=6.0;

/// After this time without anything new, nobody knows how long it takes.
const STALLED: f64 = 3.;

/// How much the time that is left may be wrong before another one is shown: a part of it, and in seconds.
const TOLERANCE: (f64, f64) = (0.2, 2.);

const BUFFER: usize = 64 * 1024;

/// All that run, to clean up after them when the app ends.
static RUNNING: Mutex<Vec<Weak<State>>> = Mutex::new(Vec::new());

/// A download, which the thread that does it shares with the view that shows it.
#[derive(Clone)]
pub struct Transfer(Arc<State>);

#[derive(Default)]
struct State {
    loaded: AtomicU64,
    /// 0 as long as nobody knows it.
    total: AtomicU64,
    is_cancelled: AtomicBool,
    /// The file that isn't whole yet. Who holds this is the only one that makes, renames or removes it.
    part: Mutex<Option<PathBuf>>,
}

impl State {
    fn part(&self) -> MutexGuard<'_, Option<PathBuf>> {
        self.part.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn remove_part(&self) {
        let mut part = self.part();
        // Windows doesn't remove a file that is still open, so the thread tries it again at its end.
        part.take_if(|path| fs::remove_file(path).is_ok());
    }
}

impl PartialEq for Transfer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Transfer {
    pub fn new() -> Self {
        let state = Arc::new(State::default());
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        running.retain(|it| it.strong_count() > 0);
        running.push(Arc::downgrade(&state));
        Self(state)
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.is_cancelled.load(Relaxed)
    }

    /// Ends it. What is there of the file goes with [`Self::clean_up`].
    pub fn cancel(&self) {
        self.0.is_cancelled.store(true, Relaxed);
    }

    /// Removes the file if it isn't whole, also while the download still waits for Hermes.
    pub fn clean_up(&self) {
        self.0.remove_part();
    }

    /// Lets `load` write a new file at `part`, which `keep` then moves to its place. Whatever goes wrong,
    /// `part` is gone after it.
    pub fn run<T>(
        &self,
        part: PathBuf,
        load: impl FnOnce(&Path) -> Result<()>,
        keep: impl FnOnce(&Path) -> Result<T>,
    ) -> Result<T> {
        {
            let mut place = self.0.part();
            self.check()?;
            let folder = part.parent().unwrap_or(&part).display();
            File::create_new(&part).map_err(|error| cant_write(folder, error))?;
            *place = Some(part.clone());
        }
        let result = load(&part).and_then(|()| {
            let mut place = self.0.part();
            self.check()?;
            let kept = keep(&part)?;
            *place = None;
            Ok(kept)
        });
        if result.is_err() {
            self.clean_up();
        }
        result
    }

    /// Opens the file that [`Self::run`] made, empty again for each try. It never makes one, since a file
    /// that is gone was cancelled and has to stay gone.
    pub fn open(&self, part: &Path) -> Result<File> {
        self.check()?;
        OpenOptions::new().write(true).truncate(true).open(part).context("Can't write the file")
    }

    pub(super) fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            bail!("The download was cancelled.");
        }
        Ok(())
    }

    /// Copies a file whose size is `total`, if that is known, and counts what came.
    pub fn copy(&self, total: Option<u64>, input: &mut impl Read, output: &mut impl Write) -> Result<()> {
        self.0.loaded.store(0, Relaxed);
        self.0.total.store(total.unwrap_or(0), Relaxed);
        let stopped = || anyhow!("The download stopped before its end. Try it again.");
        let mut buffer = vec![0; BUFFER];
        let mut loaded = 0;
        loop {
            self.check()?;
            let count = match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return Err(stopped()),
            };
            output.write_all(&buffer[..count]).map_err(|error| cant_write("the file", error))?;
            loaded += count as u64;
            self.0.loaded.store(loaded, Relaxed);
        }
        if total.is_some_and(|total| loaded < total) {
            return Err(stopped());
        }
        output.flush().map_err(|error| cant_write("the file", error))
    }

    fn progress(&self) -> (u64, Option<u64>) {
        let total = Some(self.0.total.load(Relaxed)).filter(|total| *total > 0);
        (self.0.loaded.load(Relaxed), total)
    }
}

/// Says in plain words why something can't be written.
pub fn cant_write(place: impl Display, error: io::Error) -> Error {
    match error.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            anyhow!("There is no space left on the disk. Make some, and try it again.")
        }
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            anyhow!("The app isn't allowed to write to {place}.")
        }
        _ => Error::new(error).context(format!("Can't write to {place}")),
    }
}

/// Removes the files that aren't whole when the app ends.
pub fn end_all() {
    let running = std::mem::take(&mut *RUNNING.lock().unwrap_or_else(PoisonError::into_inner));
    for state in running.iter().filter_map(Weak::upgrade) {
        state.is_cancelled.store(true, Relaxed);
        state.remove_part();
    }
}

/// Whether a file is one that isn't whole yet and that a download still writes.
pub(super) fn is_running(part: &Path) -> bool {
    let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner).clone();
    running.iter().filter_map(Weak::upgrade).any(|state| state.part().as_deref() == Some(part))
}

/// What the user sees of a download. All times are in seconds since its start.
#[derive(Default)]
pub struct Meter {
    /// When how much was there, for the time that is measured.
    samples: VecDeque<(f64, u64)>,
    /// When something came the last time.
    moved_at: f64,
    /// When it will be done.
    end: Option<f64>,
}

impl Meter {
    /// Whether it takes long enough to show more than that it runs.
    pub fn is_slow(now: f64) -> bool {
        now >= QUIET
    }

    /// How far it is, if there is something to say. It has to be asked several times to know the speed.
    pub fn read(&mut self, transfer: &Transfer, now: f64) -> Option<String> {
        let (loaded, total) = transfer.progress();
        self.add(now, loaded, total);
        if !Self::is_slow(now) || (loaded == 0 && total.is_none()) {
            return None;
        }
        Some(describe(loaded, total, self.end.map(|end| end - now)))
    }

    fn add(&mut self, now: f64, loaded: u64, total: Option<u64>) {
        if self.samples.back().is_none_or(|(_, before)| loaded > *before) {
            self.moved_at = now;
        }
        self.samples.push_back((now, loaded));
        while self.samples.get(1).is_some_and(|(at, _)| now - at >= *MEASURE.end()) {
            self.samples.pop_front();
        }
        self.end = total.and_then(|total| {
            let (start, before) = *self.samples.front()?;
            let (time, count) = (now - start, loaded.saturating_sub(before));
            if time < *MEASURE.start() || count == 0 || loaded >= total || now - self.moved_at >= STALLED {
                return None;
            }
            let left = (total - loaded) as f64 * time / count as f64;
            // The speed is never quite the same. A time that only counts down is easier to read.
            let (part, seconds) = TOLERANCE;
            let is_close = |end: &f64| *end > now && (end - now - left).abs() <= (left * part).max(seconds);
            Some(self.end.filter(is_close).unwrap_or(now + left))
        });
    }
}

/// For example “42% · 18 of 43 MB · 12 s left”.
fn describe(loaded: u64, total: Option<u64>, left: Option<f64>) -> String {
    let Some(total) = total else {
        let (size, name) = unit(loaded);
        return format!("{} {name} loaded", amount(loaded, loaded, size));
    };
    let (size, name) = unit(total);
    let loaded = loaded.min(total);
    let percent = u128::from(loaded) * 100 / u128::from(total);
    let mut text =
        format!("{percent}% · {} of {} {name}", amount(loaded, total, size), amount(total, total, size));
    if let Some(left) = left {
        text += &format!(" · {} left", duration(left));
    }
    text
}

fn unit(size: u64) -> (u64, &'static str) {
    match size {
        1_000_000_000.. => (1_000_000_000, "GB"),
        1_000_000.. => (1_000_000, "MB"),
        _ => (1_000, "KB"),
    }
}

/// A size in this unit. If the whole has only one digit, all of its sizes have one more after the point.
fn amount(size: u64, whole: u64, unit: u64) -> String {
    // It never says that all is there before it is.
    let tenths = size / (unit / 10);
    match whole / unit < 10 && unit > 1_000 {
        true => format!("{}.{}", tenths / 10, tenths % 10),
        false => (tenths / 10).to_string(),
    }
}

fn duration(seconds: f64) -> String {
    let seconds = seconds.ceil().max(1.) as u64;
    let minutes = seconds.div_ceil(60);
    match (seconds, minutes) {
        (..60, _) => format!("{seconds} s"),
        (_, ..60) => format!("{minutes} min"),
        _ if minutes.is_multiple_of(60) => format!("{} h", minutes / 60),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    const MB: u64 = 1_000_000;

    #[test]
    fn says_how_far_it_is() {
        assert_eq!(describe(18 * MB, Some(43 * MB), Some(11.2)), "41% · 18 of 43 MB · 12 s left");
        assert_eq!(describe(18 * MB, Some(43 * MB), None), "41% · 18 of 43 MB");
        assert_eq!(describe(450_000, Some(4_250_000), None), "10% · 0.4 of 4.2 MB");
        assert_eq!(describe(700, Some(4_250), None), "16% · 0 of 4 KB");
        assert_eq!(describe(600 * MB, Some(1_300 * MB), None), "46% · 0.6 of 1.3 GB");
        // It isn't done before the end, also if Hermes sends more than it said.
        assert_eq!(describe(43 * MB - 1, Some(43 * MB), None), "99% · 42 of 43 MB");
        assert_eq!(describe(44 * MB, Some(43 * MB), None), "100% · 43 of 43 MB");
        assert_eq!(describe(18 * MB, None, None), "18 MB loaded");
        assert_eq!(describe(1_250_000, None, Some(3.)), "1.2 MB loaded");
        assert_eq!(describe(20_500, None, None), "20 KB loaded");
    }

    #[test]
    fn says_how_long_it_takes() {
        let texts = [0., 0.4, 11.2, 59., 59.5, 61., 180., 3_541., 3_900., 7_200.].map(duration);
        let expected = ["1 s", "1 s", "12 s", "59 s", "1 min", "2 min", "3 min", "1 h", "1 h 5 min", "2 h"];
        assert_eq!(texts, expected);
    }

    /// The time that is left at each quarter of a second, for a download with this speed at each time.
    fn times(total: u64, speed: impl Fn(f64) -> f64, seconds: f64) -> Vec<(f64, Option<f64>)> {
        let mut meter = Meter::default();
        let mut loaded = 0.;
        (0..=(seconds * 4.) as usize)
            .map(|step| {
                let now = step as f64 / 4.;
                meter.add(now, loaded as u64, Some(total));
                loaded += speed(now) / 4.;
                (now, meter.end.map(|end| end - now))
            })
            .collect()
    }

    #[test]
    fn the_time_waits_until_the_speed_is_known() {
        let times = times(40 * MB, |_| 2e6, 10.);
        assert!(times.iter().all(|(now, left)| left.is_some() == (*now >= 2.)));
        assert!(times.iter().all(|(now, left)| left.is_none_or(|left| (left - (20. - now)).abs() < 0.1)));
    }

    #[test]
    fn the_time_only_counts_down_while_the_speed_is_about_the_same() {
        let speed = |now: f64| if ((now * 4.) as usize).is_multiple_of(2) { 2.4e6 } else { 1.6e6 };
        let lefts: Vec<_> = times(80 * MB, speed, 30.).iter().filter_map(|(_, left)| *left).collect();
        assert!(lefts.windows(2).all(|pair| pair[1] < pair[0]), "{lefts:?}");
    }

    #[test]
    fn the_time_follows_another_speed() {
        let times = times(100 * MB, |now| if now < 10. { 5e6 } else { 1e6 }, 20.);
        let left = times.last().unwrap().1.unwrap();
        assert!((32. ..=48.).contains(&left), "{left}");
    }

    #[test]
    fn there_is_no_time_when_nothing_comes() {
        let times = times(100 * MB, |now| if now < 5. { 5e6 } else { 0. }, 12.);
        assert!(times.iter().any(|(_, left)| left.is_some()));
        assert!(times.iter().all(|(now, left)| *now < 8.5 || left.is_none()));
    }

    #[test]
    fn a_short_download_shows_nothing_new() {
        let transfer = Transfer::new();
        let mut meter = Meter::default();
        // Hermes has not answered yet.
        assert_eq!(meter.read(&transfer, 0.7), None);
        transfer.copy(Some(4_000), &mut &[0; 4_000][..], &mut io::sink()).unwrap();
        assert_eq!(meter.read(&transfer, 0.25), None);
        assert_eq!(meter.read(&transfer, 0.75).as_deref(), Some("100% · 4 of 4 KB"));
    }

    fn folder() -> PathBuf {
        let folder = std::env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&folder).unwrap();
        folder
    }

    /// Loads a file into an empty folder, and says what is in the folder at the end.
    fn load(transfer: &Transfer, total: Option<u64>, input: &mut impl Read) -> (Result<()>, Vec<String>) {
        let folder = folder();
        let result = transfer.run(
            folder.join(".part"),
            |part| transfer.copy(total, input, &mut transfer.open(part)?),
            |part| Ok(fs::rename(part, folder.join("whole"))?),
        );
        let names = fs::read_dir(&folder).unwrap();
        let names = names.map(|it| it.unwrap().file_name().into_string().unwrap()).collect();
        fs::remove_dir_all(folder).unwrap();
        (result, names)
    }

    /// Sends a few bytes, and then does something.
    struct Then<F>(bool, F);

    impl<F: FnMut() -> io::Result<usize>> Read for Then<F> {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            if !std::mem::replace(&mut self.0, true) {
                return Ok(10);
            }
            (self.1)()
        }
    }

    #[test]
    fn only_a_whole_file_stays() {
        let whole = load(&Transfer::new(), Some(4), &mut &b"text"[..]);
        assert!(whole.0.is_ok());
        assert_eq!(whole.1, ["whole"]);
        assert_eq!(load(&Transfer::new(), None, &mut &b"text"[..]).1, ["whole"]);
        // The connection ends too early, with an error or without.
        let short = load(&Transfer::new(), Some(5), &mut &b"text"[..]);
        assert!(short.0.unwrap_err().to_string().starts_with("The download stopped"));
        assert!(short.1.is_empty());
        let broken = load(&Transfer::new(), None, &mut Then(false, || Err(ErrorKind::TimedOut.into())));
        assert!(broken.0.is_err() && broken.1.is_empty());
    }

    #[test]
    fn cancelling_leaves_no_file() {
        let transfer = Transfer::new();
        let mut input = Then(false, || {
            transfer.cancel();
            Ok(10)
        });
        let (result, names) = load(&transfer, Some(100), &mut input);
        assert!(result.is_err() && names.is_empty());
        // Neither if it is cancelled before it starts, or when all is there.
        let (result, names) = load(&transfer, Some(4), &mut &b"text"[..]);
        assert!(result.is_err() && names.is_empty());
    }

    #[test]
    fn cancelling_removes_the_file_while_hermes_sends_nothing() {
        let (transfer, folder) = (Transfer::new(), folder());
        let part = folder.join(".part");
        let result = transfer.run(
            part.clone(),
            |part| {
                assert!(part.exists());
                transfer.cancel();
                transfer.clean_up();
                assert!(!part.exists());
                Ok(())
            },
            |_| Ok(()),
        );
        assert!(result.is_err() && !part.exists());
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn a_try_after_cancelling_does_not_make_the_file_again() {
        let (transfer, folder) = (Transfer::new(), folder());
        let result = transfer.run(
            folder.join(".part"),
            |part| {
                transfer.open(part)?;
                // Hermes wants a new login, and the user cancels before the next try.
                transfer.cancel();
                transfer.clean_up();
                transfer.copy(None, &mut &b"text"[..], &mut transfer.open(part)?)
            },
            |_| Ok(()),
        );
        assert_eq!(result.unwrap_err().to_string(), "The download was cancelled.");
        // Nothing is in the folder, or this fails.
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn says_why_nothing_can_be_written() {
        let say = |kind: ErrorKind| format!("{:#}", cant_write("/a", kind.into()));
        assert!(say(ErrorKind::StorageFull).starts_with("There is no space left"));
        assert_eq!(say(ErrorKind::ReadOnlyFilesystem), "The app isn't allowed to write to /a.");
        assert_eq!(say(ErrorKind::NotADirectory), "Can't write to /a: not a directory");
    }

    #[test]
    fn opening_never_makes_a_file() {
        let folder = folder();
        assert!(Transfer::new().open(&folder.join(".part")).is_err());
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn another_try_starts_with_an_empty_file() {
        let (transfer, folder) = (Transfer::new(), folder());
        let text = transfer.run(
            folder.join(".part"),
            |part| {
                transfer.copy(None, &mut &b"a long text"[..], &mut transfer.open(part)?)?;
                transfer.copy(None, &mut &b"text"[..], &mut transfer.open(part)?)
            },
            |part| Ok(fs::read_to_string(part)?),
        );
        assert_eq!(text.unwrap(), "text");
        fs::remove_dir_all(folder).unwrap();
    }
}
