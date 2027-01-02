//! Questions to a machine that can take long, in a few threads of their own. `cx.background_spawn` has one place for each
//! processor, and a request keeps one until Hermes answers. So a slow machine could take all of them from the chats.

use futures::channel::oneshot;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
};

/// How many of them about one thing a machine gets at once. The others wait.
const MOST: usize = 2;

/// What they are about. Each has its own threads, so that slow answers to the one don't keep the other waiting.
#[derive(Clone, Copy)]
pub enum About {
    Usage,
    Limits,
    SignIns,
    /// What a routine can be made with: templates, models and skills.
    Choices,
    /// What is read aloud, and who can do that.
    Speech,
    Dictation,
    Kanban,
}

type Work = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Line {
    waiting: VecDeque<Work>,
    threads: usize,
}

/// The threads of one machine for one thing, which are there only while they have something to do. Clones share them.
#[derive(Clone, Default)]
pub struct Aside(Arc<Mutex<Line>>);

impl Aside {
    /// Does `work` once there is a place, but not if nobody waits for its result any more.
    pub fn run<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> oneshot::Receiver<T> {
        let (sender, result) = oneshot::channel();
        let mut line = self.lock();
        line.waiting.push_back(Box::new(move || {
            if !sender.is_canceled() {
                sender.send(work()).ok();
            }
        }));
        if line.threads < MOST {
            line.threads += 1;
            let this = self.clone();
            thread::spawn(move || {
                while let Some(work) = this.next() {
                    work();
                }
            });
        }
        result
    }

    /// What a thread does next. If there is nothing, it ends.
    fn next(&self) -> Option<Work> {
        let mut line = self.lock();
        let work = line.waiting.pop_front();
        if work.is_none() {
            line.threads -= 1;
        }
        work
    }

    fn lock(&self) -> MutexGuard<'_, Line> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;
    use std::sync::mpsc;

    #[test]
    fn a_slow_machine_gets_only_a_few_threads() {
        let aside = Aside::default();
        let (started, starts) = mpsc::channel();
        let (go_on, gate) = mpsc::channel::<()>();
        let gate = Arc::new(Mutex::new(gate));
        let ask = |index: usize| {
            let (started, gate) = (started.clone(), gate.clone());
            aside.run(move || {
                started.send(index).unwrap();
                gate.lock().unwrap().recv().unwrap();
                index
            })
        };
        let mut answers: Vec<_> = (0..MOST + 2).map(ask).collect();
        let mut first: Vec<_> = (0..MOST).map(|_| starts.recv().unwrap()).collect();
        first.sort();
        assert_eq!(first, (0..MOST).collect::<Vec<_>>());
        let line = aside.lock();
        assert_eq!((line.threads, line.waiting.len()), (MOST, 2), "the others wait");
        drop(line);

        // Nobody wants the first of the two that wait any more.
        drop(answers.remove(MOST));
        (0..=MOST).for_each(|_| go_on.send(()).unwrap());
        let answers: Vec<_> = answers.into_iter().map(|answer| block_on(answer).unwrap()).collect();
        assert_eq!(answers, (0..MOST).chain([MOST + 1]).collect::<Vec<_>>());
        assert_eq!(starts.try_iter().collect::<Vec<_>>(), [MOST + 1], "the dropped one never started");
    }

    #[test]
    fn another_machine_does_not_wait() {
        let (slow, other) = (Aside::default(), Aside::default());
        let (go_on, gate) = mpsc::channel::<()>();
        let gate = Arc::new(Mutex::new(gate));
        let held: Vec<_> = (0..MOST)
            .map(|_| {
                let gate = gate.clone();
                slow.run(move || gate.lock().unwrap().recv().is_ok())
            })
            .collect();
        assert_eq!(block_on(other.run(|| 7)), Ok(7));
        (0..MOST).for_each(|_| go_on.send(()).unwrap());
        assert!(held.into_iter().all(|answer| block_on(answer) == Ok(true)));
        assert_eq!(block_on(slow.run(|| 8)), Ok(8), "its threads start again");
    }
}
