//! What the user wrote about tasks of the kanban board and didn't send yet: the answer to a task, and what was put into a
//! new chat. Hermes forgets a message that a finished worker didn't read once the app says so, and these words are then
//! only here. So they are on the disk.

use crate::{
    ids::{KanbanId, ProfileId},
    kanban::answer::Unsure,
    store::{self, Saved},
};
use gpui::{App, Global, SharedString, Task};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// While the user types, it is saved this often at most.
const PAUSE: Duration = Duration::from_millis(500);

/// What the words are for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum For {
    Task(KanbanId),
    /// The chat of this profile that Hermes doesn't have yet.
    NewChat(ProfileId),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    machine: SharedString,
    of: For,
    text: String,
    /// Hermes may have it already, as a comment on the task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unsure: Option<Unsure>,
}

#[derive(Default)]
pub struct Drafts {
    all: Vec<Draft>,
    saving: Option<Task<()>>,
}

impl Global for Drafts {}

impl Drafts {
    /// Has to come before anything asks for them.
    pub fn init(cx: &mut App) {
        cx.set_global(Self { all: store::drafts(), saving: None });
    }

    fn find(&self, machine: &SharedString, of: &For) -> Option<&Draft> {
        self.all.iter().find(|it| it.machine == *machine && it.of == *of)
    }

    /// Returns whether something has changed. Nothing is kept of a draft without words.
    fn put(&mut self, machine: &SharedString, of: &For, text: &str, unsure: Option<Unsure>) -> bool {
        let new = (!text.trim().is_empty() || unsure.is_some()).then(|| Draft {
            machine: machine.clone(),
            of: of.clone(),
            text: text.to_owned(),
            unsure,
        });
        if self.find(machine, of) == new.as_ref() {
            return false;
        }
        self.all.retain(|it| it.machine != *machine || it.of != *of);
        self.all.extend(new);
        true
    }

    /// The words, if there are some.
    pub fn text<'a>(machine: &SharedString, of: &For, cx: &'a App) -> &'a str {
        cx.try_global::<Self>().and_then(|it| it.find(machine, of)).map_or("", |it| &it.text)
    }

    pub fn unsure(machine: &SharedString, of: &For, cx: &App) -> Option<Unsure> {
        cx.try_global::<Self>()?.find(machine, of)?.unsure.clone()
    }

    /// Takes over what the user types, and saves it soon.
    pub fn write(machine: &SharedString, of: &For, text: &str, cx: &mut App) {
        let unsure = Self::unsure(machine, of, cx);
        let drafts = cx.default_global::<Self>();
        if drafts.put(machine, of, text, unsure) && drafts.saving.is_none() {
            let saving = cx.spawn(async move |cx| {
                cx.background_executor().timer(PAUSE).await;
                cx.update(|cx| drop(Self::save(cx)));
            });
            cx.default_global::<Self>().saving = Some(saving);
        }
    }

    pub fn set_unsure(machine: &SharedString, of: &For, unsure: Option<Unsure>, cx: &mut App) {
        let text = Self::text(machine, of, cx).to_owned();
        cx.default_global::<Self>().put(machine, of, &text, unsure);
    }

    /// Says whether all of it is on the disk now.
    pub fn save(cx: &mut App) -> impl Future<Output = Saved> + use<> {
        let drafts = cx.default_global::<Self>();
        drafts.saving = None;
        store::save_drafts(drafts.all.clone())
    }

    /// The user removed a machine.
    pub fn forget(machine: &SharedString, cx: &mut App) {
        cx.default_global::<Self>().all.retain(|it| it.machine != *machine);
        drop(Self::save(cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_draft_is_there_once() {
        let mut drafts = Drafts::default();
        let (home, task) = (SharedString::from("home"), For::Task("t_1".into()));
        assert!(drafts.put(&home, &task, "Clay", None));
        assert!(!drafts.put(&home, &task, "Clay", None), "nothing to save");
        assert!(drafts.put(&home, &task, "Clay, please", None));
        assert!(drafts.put(&home, &For::NewChat("work".into()), "About it", None));
        assert!(drafts.put(&"shed".into(), &task, "Slate", None));
        assert_eq!(drafts.find(&home, &task).unwrap().text, "Clay, please");
        let text = serde_json::to_string(&drafts.all).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Draft>>(&text).unwrap(), drafts.all);
        assert!(drafts.put(&home, &task, " \n", None));
        assert!(drafts.find(&home, &task).is_none() && drafts.all.len() == 2);
    }
}
