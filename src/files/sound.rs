//! Plays the sound of a file, with the program that reading aloud uses too. A chat and a group each hold one [`Sound`],
//! and there is one in the whole app: `voice::take_for_sound`.
//!
//! The file is the one copy that there is, or is downloaded as for “Open”. The program gets it open, so it may move
//! while it is played. Without its [`Sound`], the task ends, and the program with it.

use super::{Fetched, Label, file_box, file_buttons, length::length, named_box};
use crate::{
    chat::elapsed,
    refs,
    theme::{Theme, bar, file_name, image_icon},
    voice::{
        self,
        play::{self, Player},
    },
};
use anyhow::{Context as _, Result};
use gpui::{Context, Div, Hsla, SharedString, Stateful, Task, div, prelude::*, rems};
use gpui_kit::component::{Icon, IconName, button::Button};
use std::{
    fs::File,
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};

/// How often the app looks whether the sound is over.
const LOOK: Duration = Duration::from_millis(100);

const NOT_PLAYED: &str = "Can't play it here. Try Open.";

pub struct Sound {
    /// The file, by the name that its view has for it.
    key: String,
    length: Option<Duration>,
    /// When it began to play. It is fetched before that.
    started: Option<Instant>,
    /// The whole seconds that are shown.
    seconds: u64,
    task: Option<Task<()>>,
}

impl Sound {
    fn new(key: &str) -> Self {
        Self { key: key.to_owned(), length: None, started: None, seconds: 0, task: None }
    }

    pub fn is_of(&self, key: &str) -> bool {
        self.key == key
    }

    /// How far it is: a thin line, and below it the time. There is neither before it plays, and no line if nobody
    /// knows the length.
    pub fn line(&self, theme: Theme) -> Option<Div> {
        self.started?;
        let passed = self.seconds as f64;
        let line = self.length.map(|length| {
            let share = passed / length.as_secs_f64().max(1.);
            bar(share, 10., theme.accent, theme.border).w_full().max_w(rems(10.)).h(rems(0.125))
        });
        let time = div().text_xs().line_height(rems(1.125)).text_color(theme.muted).truncate();
        Some(div().children(line).child(time.child(time_of(passed, self.length))))
    }
}

/// For example “12s of 1m 05s”.
fn time_of(passed: f64, length: Option<Duration>) -> String {
    match length {
        // A whole second less than is there would never be reached.
        Some(length) => {
            let length = length.as_secs_f64().round().max(1.);
            format!("{} of {}", elapsed(passed.min(length)), elapsed(length))
        }
        None => elapsed(passed),
    }
}

/// Whether the box of this file has “Play”.
pub fn is_offered(path: &str) -> bool {
    // Drawing never looks at the disk, so this is found out once.
    static HAS_PROGRAM: LazyLock<bool> = LazyLock::new(|| play::program().is_some());
    offers(path, *HAS_PROGRAM)
}

fn offers(path: &str, has_program: bool) -> bool {
    has_program && refs::is_sound(path)
}

/// The sound of a file that is here, which blocks.
pub fn read(path: &Path) -> Result<Fetched> {
    let mut file = File::open(path).context("Can't read the file")?;
    let length = length(&mut file);
    Ok(Fetched::Sound(file, length))
}

/// A view of files that can play one of them.
pub trait Sounds: Sized + 'static {
    fn sound(&mut self) -> &mut Option<Sound>;
    /// Ends the download of this file, if it is one to play it.
    fn end_fetch(&mut self, key: &str, cx: &mut Context<Self>);
    fn cannot_play(&mut self, key: &str, why: SharedString);

    fn stop_sound(&mut self, cx: &mut Context<Self>) {
        if let Some(sound) = self.sound().take() {
            self.end_fetch(&sound.key, cx);
            cx.notify();
        }
    }
}

/// Makes this file the one that sounds, for a click on “Play”. All else that sounds or listens stops.
pub fn begin<V: Sounds>(this: &mut V, key: &str, cx: &mut Context<V>) {
    this.stop_sound(cx);
    voice::take_for_sound(V::stop_sound, cx);
    *this.sound() = Some(Sound::new(key));
    cx.notify();
}

/// Plays what was fetched for [`begin`], unless the user has stopped it since.
pub fn play<V: Sounds>(this: &mut V, key: &str, file: File, length: Option<Duration>, cx: &mut Context<V>) {
    let Some(sound) = this.sound().as_mut().filter(|it| it.is_of(key)) else { return };
    let task = cx.spawn(async move |this, cx| {
        let player = cx.background_spawn(async move { Player::file(file) }).await;
        let is_played = match player {
            Ok(player) => {
                let started = Instant::now();
                loop {
                    let shows = this.update(cx, |this, cx| {
                        let Some(sound) = this.sound() else { return };
                        let seconds = started.elapsed().as_secs();
                        if sound.started.is_none() || sound.seconds != seconds {
                            (sound.started, sound.seconds) = (Some(started), seconds);
                            cx.notify();
                        }
                    });
                    if shows.is_err() {
                        return;
                    }
                    match player.result() {
                        Some(is_played) => break is_played,
                        None => cx.background_executor().timer(LOOK).await,
                    }
                }
            }
            Err(_) => false,
        };
        this.update(cx, |this, cx| {
            let Some(sound) = this.sound().take() else { return };
            if !is_played {
                this.cannot_play(&sound.key, NOT_PLAYED.into());
            }
            cx.notify();
        })
        .ok();
    });
    sound.length = length;
    sound.task = Some(task);
}

/// The buttons of a file while it sounds and another button waits for it.
pub fn buttons(stop: Option<Button>, rest: Div) -> Div {
    file_buttons().children(stop).child(rest.min_w_0())
}

/// The box of a file, with the line of its sound below the name.
pub fn sound_box(
    id: SharedString,
    label: Label,
    line: Option<Div>,
    note: Option<(SharedString, Hsla)>,
    is_error: bool,
    buttons: Div,
    theme: Theme,
) -> Stateful<Div> {
    let Some(line) = line else { return file_box(id, label, note, is_error, buttons, theme) };
    let Label { name, is_image, menus } = label;
    let icon = if is_image { image_icon() } else { Icon::new(IconName::File) };
    let texts = div().id(("texts", menus)).child(file_name(name)).child(line);
    // The line stands where the note is otherwise, and only an error has to be read at the same time.
    named_box(id, icon, texts, note.filter(|_| is_error), is_error, buttons, theme)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{
        copies::Source,
        kit::{Kit, SENT},
        transfer::Transfer,
    };
    use std::{fs, io::Read};

    #[test]
    fn play_needs_a_program_and_a_format_that_it_reads() {
        for path in ["a.mp3", "/srv/out/voice.OGG", "b.opus", "c.wav", "d.flac"] {
            assert!(offers(path, true), "{path}");
            assert!(!offers(path, false), "there is no program");
        }
        for path in ["a.m4a", "b.mp4", "c.pdf", "mp3"] {
            assert!(!offers(path, true), "{path}");
        }
    }

    #[test]
    fn says_how_far_it_is() {
        let length = |seconds: f64| Some(Duration::from_secs_f64(seconds));
        assert_eq!(time_of(12., length(65.2)), "12s of 1m 05s");
        assert_eq!(time_of(70., length(65.)), "1m 05s of 1m 05s", "never more than all");
        assert_eq!(time_of(0., length(0.2)), "0s of 1s");
        assert_eq!(time_of(61., None), "1m 01s");
    }

    #[test]
    fn plays_the_one_copy_and_downloads_one_that_is_gone() {
        let kit = Kit::new();
        let source = Source::in_chat(&"m".into(), &Default::default(), "/srv/out/voice.mp3");
        let play = |load: &dyn Fn(&Path) -> Result<()>| {
            let fetched = kit.copies.use_file(&source, "chat", &Transfer::new(), load, read)?;
            let Fetched::Sound(mut file, _) = fetched else { panic!("no sound") };
            let mut text = String::new();
            file.read_to_string(&mut text)?;
            Ok::<_, anyhow::Error>(text)
        };
        let load = |part: &Path| kit.load(part);
        assert_eq!(play(&load).unwrap(), SENT);
        assert_eq!(play(&load).unwrap(), SENT);
        assert_eq!(kit.loads.get(), 1, "there is never a second copy");
        fs::remove_file(kit.cached(&source)).unwrap();
        assert!(play(&|_| anyhow::bail!("Hermes has no such file.")).is_err());
        assert_eq!(play(&load).unwrap(), SENT);
    }
}
