//! The programs of PipeWire that record and play. All of them end with the app.

use std::{
    env, io,
    path::PathBuf,
    process::{Child, ChildStdout, Command},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

/// Those that run. Once the app ends, no other one starts.
static RUNNING: Mutex<Running> = Mutex::new(Running { is_over: false, programs: Vec::new() });

struct Running {
    is_over: bool,
    programs: Vec<Program>,
}

/// Finds one of these programs as a shell would.
pub fn find(names: &[&str]) -> Option<PathBuf> {
    let folders = env::var_os("PATH").map(|path| env::split_paths(&path).collect::<Vec<_>>())?;
    let paths = names.iter().flat_map(|name| folders.iter().map(move |folder| folder.join(name)));
    paths.into_iter().find(|path| path.is_file())
}

/// A program that was started. Clones are the same one.
#[derive(Clone)]
pub struct Program(Arc<Mutex<Child>>);

impl Program {
    pub fn start(command: &mut Command) -> io::Result<Self> {
        let mut running = lock(&RUNNING);
        if running.is_over {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let this = Self(Arc::new(Mutex::new(command.spawn()?)));
        running.programs.push(this.clone());
        Ok(this)
    }

    pub fn output(&self) -> Option<ChildStdout> {
        lock(&self.0).stdout.take()
    }

    /// Ends it at once. If it has ended already, this does nothing.
    pub fn end(&self) {
        lock(&self.0).kill().ok();
    }

    /// How it ended, if it has.
    pub fn result(&self) -> Option<bool> {
        let result = lock(&self.0).try_wait();
        let result = result.map(|status| status.map(|it| it.success())).unwrap_or(Some(false));
        if result.is_some() {
            lock(&RUNNING).programs.retain(|it| !Arc::ptr_eq(&it.0, &self.0));
        }
        result
    }
}

/// Ends all that run. It is called when the app ends.
pub fn end_all() {
    let mut running = lock(&RUNNING);
    running.is_over = true;
    running.programs.drain(..).for_each(|program| program.end());
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
