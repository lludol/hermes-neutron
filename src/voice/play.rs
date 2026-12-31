//! Plays what Hermes made of a text, with the sound of this computer.

use super::program::{Program, find};
use anyhow::{Context, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub fn program() -> Option<PathBuf> {
    find(&["pw-play", "paplay"])
}

/// The sound goes on as long as this is there.
pub struct Player(Program);

impl Player {
    /// Starts to play a sound that Hermes sent. This blocks for a moment.
    pub fn start(data_url: &str) -> Result<Self> {
        Self::file(nameless(&bytes(data_url)?).context("There is no space for the sound.")?)
    }

    /// Starts to play what is in a file, which may move while it is played. This blocks for a moment.
    pub fn file(file: File) -> Result<Self> {
        Self::with(&program().context("There is no program that plays sound.")?, file)
    }

    fn with(program: &Path, file: File) -> Result<Self> {
        // The programs need a file that they can go back in, and a pipe is none.
        let mut command = Command::new(program);
        let command = command.arg("/dev/stdin").stdin(file).stdout(Stdio::null()).stderr(Stdio::null());
        Ok(Self(Program::start(command).context("The sound can't be played.")?))
    }

    /// Whether all of it was played, once it is over.
    pub fn result(&self) -> Option<bool> {
        self.0.result()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.0.end();
        // Its parent has to ask how it ended.
        let program = self.0.clone();
        std::thread::spawn(move || {
            while program.result().is_none() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
    }
}

fn bytes(data_url: &str) -> Result<Vec<u8>> {
    let sound = data_url.strip_prefix("data:audio/").and_then(|it| it.split_once(";base64,"));
    let Some(sound) = sound.and_then(|(_, sound)| BASE64_STANDARD.decode(sound).ok()) else {
        bail!("Hermes sent something that isn't sound.")
    };
    Ok(sound)
}

/// A file for this user only, which has no name any more once this returns. So nothing is left of it, also after a
/// crash.
fn nameless(bytes: &[u8]) -> std::io::Result<File> {
    let folder = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|it| it.is_dir());
    let path = folder.unwrap_or_else(env::temp_dir).join(format!("hermes-neutron-{}", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path)?;
    let result = fs::remove_file(&path);
    file.write_all(bytes)?;
    file.rewind()?;
    result.map(|()| file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn only_sound_is_played() {
        assert_eq!(bytes("data:audio/mpeg;base64,aGk=").unwrap(), b"hi");
        for other in ["", "data:text/plain;base64,aGk=", "data:audio/mpeg;base64,???", "/srv/a.mp3"] {
            assert!(bytes(other).is_err(), "{other}");
        }
    }

    /// How a fake program ends, which gets the sound as the real ones do. `None` if it still runs after a while.
    fn played(script: &str) -> (Option<bool>, Player) {
        let player = Player::with(Path::new("/bin/sh"), nameless(script.as_bytes()).unwrap()).unwrap();
        let result = (0..100).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            player.result()
        });
        (result, player)
    }

    #[test]
    fn says_how_a_sound_ended_and_leaves_no_process() {
        // `/bin/sh /dev/stdin` runs what the file says.
        assert_eq!(played("exit 0").0, Some(true));
        assert_eq!(played("exit 1").0, Some(false), "a format that it can't play");
        let (result, player) = played("exec /bin/sleep 60");
        assert_eq!(result, None);
        let program = player.0.clone();
        drop(player);
        let ended = (0..200).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            program.result()
        });
        assert_eq!(ended, Some(false));
    }

    #[test]
    fn a_program_that_is_missing_is_an_error() {
        assert!(Player::with(Path::new("/nowhere/pw-play"), nameless(b"a").unwrap()).is_err());
    }

    #[test]
    fn the_file_can_be_read_again() {
        let file = nameless(b"sound").unwrap();
        let output = Command::new("/bin/cat").arg("/dev/stdin").stdin(file).output().unwrap();
        assert_eq!(output.stdout, b"sound");
        let mut text = String::new();
        nameless(b"a").unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "a");
    }
}
