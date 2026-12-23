//! Runs scripts in the shell of this computer, and ends them with everything that they started.

use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    pub text: String,
    /// The home folder if there is none.
    pub folder: Option<String>,
    pub input: String,
    pub is_login: bool,
    pub timeout: Duration,
}

pub struct End {
    /// What it printed, also its errors.
    pub output: String,
    pub code: i32,
    /// There was more output before.
    pub is_cut: bool,
}

pub use system::*;

#[cfg(unix)]
mod system {
    use super::{End, Script};
    use rustix::process::{Pid, Signal, kill_process, kill_process_group, setsid};
    use std::{
        collections::VecDeque,
        env, fs,
        io::{self, Read, Write},
        os::unix::process::{CommandExt, ExitStatusExt},
        path::Path,
        process::{Command, Stdio},
        sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
        thread,
        time::Duration,
    };

    /// The last of the output is kept, in bytes.
    const MAX_OUTPUT: usize = 1024 * 1024;

    /// How long output is read after the end of the shell. What it left running may never close it.
    const DRAIN: Duration = Duration::from_millis(250);

    const TIMED_OUT: i32 = 124;
    const CANCELLED: i32 = 130;

    /// Parts of the names of variables that scripts don't get, since they may hold secrets of this app or
    /// of the program that started it.
    const SECRET: [&str; 5] = ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL"];

    /// Each script is the leader of a session of processes, which all that it starts belong to. These are the
    /// sessions that may still have some, with their owners.
    static SESSIONS: Mutex<Vec<(String, Pid)>> = Mutex::new(Vec::new());

    /// A script from the time when it is allowed until its end.
    #[derive(Default)]
    pub struct Running(Mutex<Progress>);

    #[derive(Default)]
    struct Progress {
        session: Option<Pid>,
        is_cancelled: bool,
    }

    impl Running {
        /// Ends it, or keeps it from starting.
        pub fn cancel(&self) {
            let mut progress = lock(&self.0);
            progress.is_cancelled = true;
            if let Some(session) = progress.session {
                end(session);
            }
        }
    }

    pub fn path() -> Option<&'static str> {
        ["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash"].into_iter().find(|it| Path::new(it).exists())
    }

    pub fn host_name() -> String {
        rustix::system::uname().nodename().to_string_lossy().into_owned()
    }

    /// The name of the system, as it calls itself.
    pub fn os_version() -> Option<String> {
        let release = fs::read_to_string("/etc/os-release").ok()?;
        let name = release.lines().find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
        Some(name.trim_matches('"').to_owned())
    }

    /// Runs a script, and waits for its end. What it leaves in the background goes on until `end_of` is
    /// called with the same owner.
    pub fn run(script: &Script, running: &Running, owner: &str) -> io::Result<End> {
        let shell = path().ok_or(io::ErrorKind::NotFound)?;
        let (mut reader, writer) = io::pipe()?;
        let mut command = Command::new(shell);
        command
            .args([if script.is_login { "-lc" } else { "-c" }, &script.text])
            .env_clear()
            .envs(env::vars_os().filter(|(name, _)| !may_be_secret(&name.to_string_lossy())))
            .stdin(Stdio::piped())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        if let Some(folder) = script.folder.clone().map(Into::into).or_else(env::home_dir) {
            command.current_dir(folder);
        }
        // SAFETY: between fork and exec, this only makes one system call, and touches no memory.
        unsafe {
            // Away from the terminal of this app, where `sudo` could otherwise ask for a password.
            command.pre_exec(|| Ok(setsid().map(drop)?));
        }
        let mut child = {
            let mut progress = lock(&running.0);
            if progress.is_cancelled {
                return Ok(End { output: String::new(), code: CANCELLED, is_cut: false });
            }
            let child = command.spawn()?;
            let session = Pid::from_child(&child);
            progress.session = Some(session);
            lock(&SESSIONS).push((owner.to_owned(), session));
            child
        };
        // It holds the end of the pipe that has to be closed.
        drop(command);
        let session = Pid::from_child(&child);
        if let Some(mut stdin) = child.stdin.take() {
            let input = script.input.clone();
            thread::spawn(move || stdin.write_all(input.as_bytes()).ok());
        }
        let output = Arc::new(Mutex::new(Tail::default()));
        let (closed, is_closed) = mpsc::channel();
        thread::spawn({
            let output = output.clone();
            // It reads to the very end, since what goes on in the background must be able to write.
            move || {
                let mut bytes = [0; 16 * 1024];
                while let Ok(count @ 1..) = reader.read(&mut bytes) {
                    lock(&output).push(&bytes[..count]);
                }
                closed.send(()).ok();
            }
        });
        let (ended, end_of_shell) = mpsc::channel();
        thread::spawn(move || ended.send(child.wait()).ok());
        let status = match end_of_shell.recv_timeout(script.timeout) {
            Ok(status) => Some(status?),
            Err(_) => {
                end(session);
                None
            }
        };
        let is_cancelled = {
            let mut progress = lock(&running.0);
            progress.session = None;
            progress.is_cancelled
        };
        is_closed.recv_timeout(DRAIN).ok();
        if members(session).next().is_none() {
            lock(&SESSIONS).retain(|(_, it)| *it != session);
        }
        let mut output = lock(&output);
        let (mut text, is_cut) = output.take();
        let code = match status {
            _ if is_cancelled => {
                text.push_str("\n[The user stopped the command]");
                CANCELLED
            }
            None => {
                text.push_str(&format!("\n[The command timed out after {}s]", script.timeout.as_secs()));
                TIMED_OUT
            }
            Some(status) => status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or_default()),
        };
        Ok(End { output: text, code, is_cut })
    }

    /// Whether a script of an owner still runs, or something that it left in the background.
    pub fn has_any(owner: &str) -> bool {
        let all = lock(&SESSIONS).clone();
        let mut sessions = all.into_iter().filter(|(it, _)| it == owner).map(|(_, session)| session);
        sessions.any(|session| members(session).next().is_some())
    }

    /// Ends everything that the scripts of an owner left running.
    pub fn end_of(owner: &str) {
        end_where(|it| it == owner);
    }

    pub fn end_all() {
        end_where(|_| true);
    }

    fn end_where(is_meant: impl Fn(&str) -> bool) {
        let meant = lock(&SESSIONS).extract_if(.., |(owner, _)| is_meant(owner)).collect::<Vec<_>>();
        meant.into_iter().for_each(|(_, session)| end(session));
    }

    fn end(session: Pid) {
        kill_process_group(session, Signal::KILL).ok();
        for process in members(session) {
            kill_process(process, Signal::KILL).ok();
        }
    }

    /// The processes of a session. Only Linux lists them. Elsewhere, those that a script puts into a group of
    /// their own aren't found.
    fn members(session: Pid) -> impl Iterator<Item = Pid> {
        let all = fs::read_dir("/proc").into_iter().flatten().flatten();
        let all = all.filter_map(|entry| Pid::from_raw(entry.file_name().to_str()?.parse().ok()?));
        all.filter(move |process| session_of(*process) == Some(session))
    }

    /// `getsid` of rustix can't be used: kernel threads have the session 0, which its type has no room for.
    fn session_of(process: Pid) -> Option<Pid> {
        let stat = fs::read_to_string(format!("/proc/{}/stat", process.as_raw_nonzero())).ok()?;
        // The name of the program comes before, in brackets, and may contain anything.
        let (_, fields) = stat.rsplit_once(')')?;
        Pid::from_raw(fields.split_whitespace().nth(3)?.parse().ok().filter(|session| *session > 0)?)
    }

    fn may_be_secret(name: &str) -> bool {
        let name = name.to_ascii_uppercase();
        name.ends_with("_KEY") || name.starts_with("HERMES_") || SECRET.iter().any(|it| name.contains(it))
    }

    /// The last of an output.
    #[derive(Default)]
    struct Tail {
        bytes: VecDeque<u8>,
        is_cut: bool,
        /// Nobody asks for the rest.
        is_taken: bool,
    }

    impl Tail {
        fn push(&mut self, bytes: &[u8]) {
            if self.is_taken {
                return;
            }
            self.bytes.extend(bytes);
            if let Some(count @ 1..) = self.bytes.len().checked_sub(MAX_OUTPUT) {
                self.bytes.drain(..count);
                self.is_cut = true;
            }
        }

        fn take(&mut self) -> (String, bool) {
            self.is_taken = true;
            let bytes: Vec<u8> = std::mem::take(&mut self.bytes).into();
            // The cut may be within a letter, whose other bytes all start with the bits 10.
            let part = bytes.iter().take(3).take_while(|byte| self.is_cut && **byte & 0xc0 == 0x80).count();
            (String::from_utf8_lossy(&bytes[part..]).into_owned(), self.is_cut)
        }
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::Instant;

        fn script(text: &str) -> Script {
            let timeout = Duration::from_secs(20);
            Script { text: text.into(), folder: None, input: String::new(), is_login: false, timeout }
        }

        fn run_it(script: &Script) -> (String, i32) {
            let end = run(script, &Running::default(), "test").unwrap();
            (end.output, end.code)
        }

        #[test]
        fn runs_scripts() {
            assert_eq!(run_it(&script("echo a; echo b >&2; exit 3")), ("a\nb\n".into(), 3));
            assert_eq!(run_it(&Script { input: "in".into(), ..script("cat") }), ("in".into(), 0));
            assert_eq!(
                run_it(&Script { folder: Some("/usr".into()), ..script("pwd") }),
                ("/usr\n".into(), 0)
            );
            assert_eq!(run_it(&script("kill -9 $$")).1, 137);
            assert!(
                run(&Script { folder: Some("/no/such".into()), ..script("pwd") }, &Running::default(), "")
                    .is_err()
            );
            // It has no terminal, so nothing can ask there.
            assert_eq!(run_it(&script("(: </dev/tty) 2>/dev/null || echo none")).0, "none\n");
        }

        #[test]
        fn keeps_the_end_of_long_output() {
            let end = run(&script("yes é | head -c 3000000; echo end"), &Running::default(), "test").unwrap();
            assert!(end.is_cut && end.output.len() <= MAX_OUTPUT && end.output.ends_with("end\n"));
            assert!(!end.output.contains('\u{fffd}'));
        }

        #[test]
        fn a_late_script_is_ended() {
            let start = Instant::now();
            let timeout = Duration::from_millis(300);
            let (output, code) = run_it(&Script { timeout, ..script("echo a; sleep 31.7; echo b") });
            assert!(output.starts_with("a\n[") || output.starts_with("a\n\n["), "{output}");
            assert_eq!(code, TIMED_OUT);
            assert!(start.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn nothing_is_left_behind() {
            // A group of its own, as Hermes starts what goes on in the background.
            let text = "set -m; (nohup sleep 41.3 >/dev/null 2>&1 & echo $!)";
            let end = run(&script(text), &Running::default(), "background").unwrap();
            let process = Pid::from_raw(end.output.trim().parse().unwrap()).unwrap();
            let is_there = || session_of(process).is_some();
            assert!(is_there());
            end_of("someone else");
            assert!(is_there());
            end_of("background");
            let start = Instant::now();
            while is_there() && start.elapsed() < Duration::from_secs(5) {
                thread::sleep(Duration::from_millis(20));
            }
            assert!(!is_there());
        }

        #[test]
        fn a_cancelled_script_never_starts() {
            let running = Running::default();
            running.cancel();
            let end = run(&script("echo a"), &running, "test").unwrap();
            assert_eq!((end.output.as_str(), end.code), ("", CANCELLED));
        }

        #[test]
        fn secrets_stay_here() {
            assert!(["GITHUB_TOKEN", "HERMES_URL", "api_key", "DB_PASSWORD"].into_iter().all(may_be_secret));
            assert!(!["PATH", "HOME", "LANG", "KEYBOARD"].into_iter().any(may_be_secret));
        }
    }
}

/// There is no such shell on Windows.
#[cfg(not(unix))]
mod system {
    use super::{End, Script};
    use std::io;

    #[derive(Default)]
    pub struct Running;

    impl Running {
        pub fn cancel(&self) {}
    }

    pub fn path() -> Option<&'static str> {
        None
    }

    pub fn host_name() -> String {
        String::new()
    }

    pub fn os_version() -> Option<String> {
        None
    }

    pub fn run(_: &Script, _: &Running, _: &str) -> io::Result<End> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn has_any(_: &str) -> bool {
        false
    }

    pub fn end_of(_: &str) {}

    pub fn end_all() {}
}
