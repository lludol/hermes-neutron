//! Records from the microphone of this computer. What is said stays in memory, and is never written to the disk.
//!
//! The microphone goes off by itself after `LONGEST`, and as soon as nobody can see any more that it is on. The thread
//! that reads the sound looks after that, so that it also works while the window is busy.

use super::program::{Program, find, lock};
use base64::{Engine, prelude::BASE64_STANDARD};
use std::{
    io::{self, Read},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime},
};

/// The most that is recorded at once. As text for Hermes, that is 13 MB of the 25 MB that it takes.
pub const LONGEST: Duration = Duration::from_secs(5 * 60);

/// How long the microphone stays on while the line that says so isn't drawn. It is drawn every second.
const UNSEEN: Duration = Duration::from_secs(5);

/// A longer gap between two looks at the clock means that the computer slept.
const SLEPT: Duration = Duration::from_secs(5);

/// Without any sound data for this long, there is no microphone. Some need a moment to wake up.
const NO_SOUND: Duration = Duration::from_secs(5);

/// What the services that write speech down work with.
const RATE: usize = 16_000;
const BYTES_PER_SECOND: usize = RATE * 2;

/// The loudest value in a recording with a microphone that is muted or gone.
const SILENCE: u16 = 10;

/// Something that was said and isn't text yet. Clones share the sound.
#[derive(Clone)]
pub struct Take {
    /// 16 bits for each sample, the low byte first.
    sound: Arc<Vec<u8>>,
    is_silent: bool,
}

/// Why the microphone went off without the user.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    Longest,
    Unseen,
    Slept,
    /// No microphone sends anything.
    NoSound,
    /// The program ended.
    Ended,
}

struct Heard {
    sound: Vec<u8>,
    loudest: u16,
    started_at: Instant,
    seen_at: Instant,
    looked_at: SystemTime,
    over: Option<Why>,
}

/// The microphone is on as long as this is there.
pub struct Recorder {
    program: Program,
    heard: Arc<Mutex<Heard>>,
}

pub fn program() -> Option<PathBuf> {
    find(&["pw-record"])
}

impl Heard {
    fn new() -> Self {
        let now = Instant::now();
        let looked_at = SystemTime::now();
        Self { sound: Vec::new(), loudest: 0, started_at: now, seen_at: now, looked_at, over: None }
    }

    /// Takes over sound, and nothing after the longest time.
    fn hear(&mut self, sound: &[u8]) {
        if self.over.is_some() {
            return;
        }
        let most = LONGEST.as_secs() as usize * BYTES_PER_SECOND;
        let sound = &sound[..sound.len().min(most - self.sound.len().min(most))];
        // A sample can be split between two reads.
        let start = self.sound.len() & !1;
        self.sound.extend_from_slice(sound);
        let samples =
            self.sound[start..].as_chunks().0.iter().map(|it| i16::from_le_bytes(*it).unsigned_abs());
        self.loudest = samples.max().unwrap_or_default().max(self.loudest);
    }

    /// Whether the microphone has to go off now, and why.
    fn look(&mut self, now: Instant, clock: SystemTime) -> Option<Why> {
        // The clock of `Instant` stands still while the computer sleeps. A clock that was set back says nothing.
        let gap = clock.duration_since(self.looked_at).unwrap_or_default();
        self.looked_at = clock;
        self.over = self.over.or(match () {
            _ if gap > SLEPT => Some(Why::Slept),
            _ if now.saturating_duration_since(self.seen_at) > UNSEEN => Some(Why::Unseen),
            _ if self.sound.len() >= LONGEST.as_secs() as usize * BYTES_PER_SECOND => Some(Why::Longest),
            _ if self.sound.is_empty() && now.saturating_duration_since(self.started_at) > NO_SOUND => {
                Some(Why::NoSound)
            }
            _ => None,
        });
        self.over
    }
}

impl Recorder {
    /// Turns the microphone on. This blocks for a moment.
    pub fn start() -> io::Result<Self> {
        let program = program().ok_or(io::ErrorKind::NotFound)?;
        Self::start_with(Command::new(program).args([
            "--raw",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "s16",
            "-",
        ]))
    }

    fn start_with(command: &mut Command) -> io::Result<Self> {
        let command = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let this = Self { program: Program::start(command)?, heard: Arc::new(Mutex::new(Heard::new())) };
        let mut output = this.program.output().ok_or(io::ErrorKind::BrokenPipe)?;
        let (program, heard) = (this.program.clone(), this.heard.clone());
        thread::spawn(move || {
            let mut sound = [0; 4096];
            while let Ok(count @ 1..) = output.read(&mut sound) {
                let mut heard = lock(&heard);
                heard.hear(&sound[..count]);
                if heard.look(Instant::now(), SystemTime::now()).is_some() {
                    program.end();
                }
            }
            lock(&heard).over.get_or_insert(Why::Ended);
            program.end();
            while program.result().is_none() {
                thread::sleep(Duration::from_millis(20));
            }
        });
        Ok(this)
    }

    /// The line that says that the microphone is on is being drawn.
    pub fn seen(&self) {
        lock(&self.heard).seen_at = Instant::now();
    }

    /// Whether the microphone went off by itself, and why. No sound may come, so it is asked for regularly.
    pub fn over(&self) -> Option<Why> {
        let over = lock(&self.heard).look(Instant::now(), SystemTime::now());
        if over.is_some() {
            self.program.end();
        }
        over
    }

    /// How long it has recorded, and whether anything was to be heard.
    pub fn progress(&self) -> (Duration, bool) {
        let heard = lock(&self.heard);
        (length(&heard.sound), heard.loudest > SILENCE)
    }

    /// Turns the microphone off.
    pub fn stop(self) -> Take {
        self.program.end();
        let mut heard = lock(&self.heard);
        heard.over.get_or_insert(Why::Ended);
        let mut sound = std::mem::take(&mut heard.sound);
        sound.truncate(sound.len() & !1);
        Take { sound: Arc::new(sound), is_silent: heard.loudest <= SILENCE }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.program.end();
    }
}

fn length(sound: &[u8]) -> Duration {
    Duration::from_millis((sound.len() * 1000 / BYTES_PER_SECOND) as u64)
}

impl Take {
    pub fn length(&self) -> Duration {
        length(&self.sound)
    }

    /// Whether there is nothing in it at all, as from a microphone that is muted.
    pub fn is_silent(&self) -> bool {
        self.is_silent
    }

    #[cfg(test)]
    pub fn of(samples: &[i16]) -> Self {
        let mut heard = Heard::new();
        heard.hear(&samples.iter().flat_map(|it| it.to_le_bytes()).collect::<Vec<_>>());
        Self { sound: Arc::new(heard.sound), is_silent: heard.loudest <= SILENCE }
    }

    /// The file for Hermes.
    pub fn data_url(&self) -> String {
        let file = [&header(self.sound.len())[..], &self.sound].concat();
        format!("data:audio/wav;base64,{}", BASE64_STANDARD.encode(file))
    }
}

/// The start of a WAV file with so many bytes of sound.
fn header(length: usize) -> Vec<u8> {
    let number = |it: usize| (it as u32).to_le_bytes();
    let mut header = Vec::with_capacity(44);
    header.extend(b"RIFF");
    header.extend(number(36 + length));
    header.extend(b"WAVEfmt ");
    header.extend(number(16));
    // Plain samples, and one channel.
    header.extend([1, 0, 1, 0]);
    header.extend(number(RATE));
    header.extend(number(BYTES_PER_SECOND));
    // Bytes and bits for each sample.
    header.extend([2, 0, 16, 0]);
    header.extend(b"data");
    header.extend(number(length));
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn shell(text: &str) -> Recorder {
        Recorder::start_with(Command::new("/bin/sh").args(["-c", text])).unwrap()
    }

    #[test]
    fn a_take_is_a_wav_file() {
        let take = Take::of(&[1, 2]);
        let url = take.data_url();
        let file = BASE64_STANDARD.decode(url.strip_prefix("data:audio/wav;base64,").unwrap()).unwrap();
        let expected =
            b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0";
        assert_eq!(file, [&expected[..], &[1, 0, 2, 0]].concat());
    }

    #[test]
    fn it_hears_whether_somebody_speaks() {
        let mut heard = Heard::new();
        heard.hear(&[0, 0, 5]);
        heard.hear(&[0, 251]);
        heard.hear(&[255]);
        assert_eq!(heard.loudest, 5, "samples that are split between two reads");
        heard.hear(&(-3000i16).to_le_bytes());
        assert_eq!(heard.loudest, 3000);
    }

    #[test]
    fn the_microphone_goes_off_by_itself() {
        let (start, clock) = (Instant::now(), SystemTime::now());
        let heard = || Heard {
            sound: vec![0; 2],
            started_at: start,
            seen_at: start,
            looked_at: clock,
            ..Heard::new()
        };
        assert_eq!(heard().look(start + 4 * SECOND, clock + 4 * SECOND), None);
        assert_eq!(heard().look(start + 6 * SECOND, clock), Some(Why::Unseen));
        assert_eq!(heard().look(start, clock + 60 * SECOND), Some(Why::Slept));
        assert_eq!(heard().look(start, clock - 60 * SECOND), None, "the clock was set back");
        let mut mute = Heard { sound: Vec::new(), seen_at: start + 6 * SECOND, ..heard() };
        assert_eq!(mute.look(start + 6 * SECOND, clock), Some(Why::NoSound));
        let mut long = heard();
        let minute = vec![1; 60 * BYTES_PER_SECOND];
        for _ in 0..4 {
            long.hear(&minute);
        }
        assert_eq!(long.look(start, clock), None);
        long.hear(&minute);
        long.hear(&minute);
        assert_eq!(long.look(start, clock), Some(Why::Longest));
        assert_eq!(length(&long.sound), LONGEST);
    }

    #[test]
    fn what_was_said_stays_when_the_program_ends() {
        let recorder = shell("printf '\\001\\100\\001\\100'");
        while recorder.over().is_none() {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(recorder.over(), Some(Why::Ended));
        assert_eq!(*recorder.stop().sound, [1, 64, 1, 64]);
    }

    #[test]
    fn the_program_ends_with_the_recorder() {
        for is_dropped in [true, false] {
            let recorder = shell("while :; do printf aa; sleep 0.01; done");
            let program = recorder.program.clone();
            while recorder.progress().0.is_zero() && !recorder.progress().1 {
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(program.result(), None);
            match is_dropped {
                true => drop(recorder),
                false => assert!(!recorder.stop().is_silent()),
            }
            let start = Instant::now();
            while program.result().is_none() {
                assert!(start.elapsed() < 5 * SECOND, "it still runs");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}
