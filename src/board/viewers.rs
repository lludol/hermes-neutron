//! The tabs Today that look at the boards. They show the tasks of all boards, and the page only one of each machine. So
//! what the page reads is shared with them, and each other board gets a machine of its own here, as long as one of these
//! tabs is in view. What they need besides the small cards is asked for here too: `src/board/known.rs`.

use super::{
    Kanban, Source, Spot,
    calls::Said,
    cards::Boards,
    known::{Known, Question, Wants},
    machine::{Instead, Machine, Next, instead},
};
use crate::{
    ago::{self, user_zone},
    api::Session,
    aside::About,
    chat::kanban,
    ids::KanbanId,
    today::rows as today,
};
use gpui::{Context, EntityId, SharedString, Task};
use jiff::Timestamp;
use std::time::Duration;

/// What comes next for the tasks of a board that aren't known enough.
enum Look {
    Ask(Session, String, Question),
    Wait(Duration),
    Nothing,
}

impl Kanban {
    /// Takes over whether a tab Today is in view, and then whether it shows what the waiting tasks wait for.
    pub fn set_viewer(&mut self, viewer: EntityId, shows_waiting: Option<bool>, cx: &mut Context<Self>) {
        let (was_watched, had_viewers) = (self.is_watched(), !self.viewers.is_empty());
        let before = match shows_waiting {
            Some(shows_waiting) => self.viewers.insert(viewer, shows_waiting),
            None => self.viewers.remove(&viewer),
        };
        if before == shows_waiting {
            return;
        }
        if was_watched != self.is_watched() {
            self.begin_all(cx);
        }
        if had_viewers == self.viewers.is_empty() {
            self.watch_all_others(cx);
        }
        self.look_at_all(cx);
        cx.notify();
    }

    /// Whether the boards are read: the page or a tab Today is in view.
    pub(super) fn is_watched(&self) -> bool {
        self.is_in_view || !self.viewers.is_empty()
    }

    fn wants(&self) -> Wants {
        let waiting = self.viewers.values().any(|it| *it);
        Wants { waiting, today: ago::today(Timestamp::now(), &user_zone()) }
    }

    pub(super) fn watch_all_others(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.machines.iter().map(|it| it.source.id.clone()).collect();
        for id in ids {
            self.watch_others(&id, cx);
        }
    }

    /// Sees to it that the boards of a machine are read that the page doesn't show, if a tab Today is in view.
    pub(super) fn watch_others(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let has_viewers = !self.viewers.is_empty();
        let Some(machine) = self.machines.iter().find(|it| it.source.id == *id) else { return };
        let (source, shown) = (machine.source.clone(), machine.slug());
        let slugs = machine.boards.list.iter().map(|(slug, _)| slug.clone());
        let mut slugs: Vec<_> = slugs.filter(|slug| has_viewers && *slug != shown).collect();
        self.others.retain(|it| {
            let place = slugs.iter().position(|slug| it.only.as_ref() == Some(slug));
            let stays = it.source.id != *id || place.is_some();
            if it.source.id == *id
                && let Some(place) = place
            {
                slugs.remove(place);
            }
            stays
        });
        for slug in slugs {
            self.others.push(Machine::of_board(source.clone(), slug.clone()));
            self.begin(&Spot { machine: id.clone(), other: Some(slug) }, cx);
        }
    }

    /// Takes over which boards a machine has. Whoever asked, they are for the page too.
    pub(super) fn take_boards(
        &mut self,
        spot: &Spot,
        said: Said<Boards>,
        cx: &mut Context<Self>,
    ) -> Option<Next> {
        let next = match (&spot.other, said) {
            (Some(_), said @ Said::Failed(_)) => self.at(spot)?.take_boards(said),
            (other, said) => {
                let machine = self.of(&spot.machine)?;
                let before = machine.slug();
                let next = machine.take_boards(said);
                if let Some(news) =
                    machine.news.as_ref().filter(|_| other.is_some() && machine.slug() != before)
                {
                    news.try_send(()).ok();
                }
                let is_there = |slug: &String| machine.boards.list.iter().any(|(it, _)| it == slug);
                if other.as_ref().is_some_and(|slug| !is_there(slug)) { Next::Stop } else { next }
            }
        };
        self.forget_boards(&spot.machine);
        self.watch_others(&spot.machine, cx);
        self.changed(cx);
        Some(next)
    }

    /// Forgets what was on the boards that a machine doesn't have any more.
    fn forget_boards(&mut self, id: &SharedString) {
        let Some(machine) = self.machines.iter().find(|it| it.source.id == *id) else { return };
        let (shown, has_boards) = (machine.slug(), machine.has_board != Some(false));
        let is_there = |slug: &str| slug == shown || machine.boards.list.iter().any(|(it, _)| it == slug);
        self.known.retain(|it| it.machine != *id || has_boards && is_there(&it.slug));
    }

    /// Takes over what was just read of a board.
    pub(super) fn know(&mut self, spot: &Spot, slug: &str, is_whole: bool, cx: &mut Context<Self>) {
        let machine = self.machines.iter().chain(&self.others).find(|it| it.spot() == *spot);
        let Some(board) = machine.and_then(|it| it.board.as_ref()) else { return };
        let is_it = |it: &Known| it.machine == spot.machine && it.slug == slug;
        let index = self.known.iter().position(is_it).unwrap_or_else(|| {
            self.known.push(Known::new(spot.machine.clone(), slug.to_owned()));
            self.known.len() - 1
        });
        if let Some(known) = self.known.get_mut(index) {
            known.take(board, is_whole);
        }
        self.look(spot, cx);
    }

    /// The socket said that something happened to these tasks.
    pub(super) fn heard_of(&mut self, spot: &Spot, slug: &str, tasks: &[KanbanId]) {
        let known = self.known.iter_mut().find(|it| it.machine == spot.machine && it.slug == slug);
        if let Some(known) = known {
            known.heard(tasks);
        }
    }

    /// Whether the whole cards of a board are read next.
    pub(super) fn wants_all(&self, spot: &Spot, slug: &str) -> bool {
        let known = self.known.iter().find(|it| it.machine == spot.machine && it.slug == slug);
        !self.viewers.is_empty() && known.is_none_or(|it| it.wants_all(&self.wants()))
    }

    fn look_at_all(&mut self, cx: &mut Context<Self>) {
        let spots: Vec<_> = self.machines.iter().chain(&self.others).map(Machine::spot).collect();
        for spot in spots {
            self.look(&spot, cx);
        }
    }

    /// Asks for what the cards of a board leave out.
    fn look(&mut self, spot: &Spot, cx: &mut Context<Self>) {
        if self.viewers.is_empty() {
            return;
        }
        let Some(slug) = self.at(spot).map(|it| it.slug()) else { return };
        let wants_all = self.wants_all(spot, &slug);
        let Some(machine) = self.at(spot) else { return };
        if wants_all {
            // All of it comes with the board.
            if let Some(news) = machine.news.as_ref().filter(|_| machine.board.is_some()) {
                news.try_send(()).ok();
            }
            return;
        }
        if machine.looking.is_some() {
            return;
        }
        let spot = spot.clone();
        machine.looking = Some(Self::look_around(spot, cx));
    }

    /// One task after another, so that many of them don't keep Hermes busy.
    fn look_around(spot: Spot, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    let next = this.next_look(&spot);
                    if let (Look::Nothing, Some(machine)) = (&next, this.at(&spot)) {
                        machine.looking = None;
                    }
                    next
                });
                let (session, slug, question) = match next {
                    Ok(Look::Ask(session, slug, question)) => (session, slug, question),
                    Ok(Look::Wait(pause)) => {
                        cx.background_executor().timer(pause).await;
                        continue;
                    }
                    Ok(Look::Nothing) | Err(_) => return,
                };
                let (id, board) = (question.id.clone(), slug.clone());
                let asking = session.aside(About::Kanban, move |session| kanban::ask(session, &id, &board));
                let answer = asking.await.unwrap_or_else(|_| Err(kanban::OFFLINE.into()));
                let learned = this.update(cx, |this, cx| {
                    let is_it = |it: &&mut Known| it.machine == spot.machine && it.slug == slug;
                    if let Some(known) = this.known.iter_mut().find(is_it) {
                        known.learn(question, &answer);
                    }
                    cx.notify();
                });
                if learned.is_err() {
                    return;
                }
            }
        })
    }

    fn next_look(&mut self, spot: &Spot) -> Look {
        let wants = self.wants();
        let has_viewers = !self.viewers.is_empty();
        let Some(machine) = self.at(spot).filter(|_| has_viewers) else { return Look::Nothing };
        let (Some(session), slug) = (machine.source.session.clone(), machine.slug()) else {
            return Look::Nothing;
        };
        let known = self.known.iter().find(|it| it.machine == spot.machine && it.slug == slug);
        let Some(known) = known else { return Look::Nothing };
        match (known.next(&wants), known.pause()) {
            (Some(question), _) => Look::Ask(session, slug, question),
            (None, Some(pause)) => Look::Wait(pause.max(Duration::from_secs(1))),
            (None, None) => Look::Nothing,
        }
    }

    /// What is known of all boards, in the order of the machines and of their boards.
    pub fn known(&self) -> Vec<&Known> {
        let place = |known: &&Known| {
            let machine = self.machines.iter().position(|it| it.source.id == known.machine)?;
            let boards = &self.machines.get(machine)?.boards.list;
            Some((machine, boards.iter().position(|(slug, _)| *slug == known.slug)))
        };
        let mut known: Vec<_> = self.known.iter().collect();
        known.sort_by_key(place);
        known
    }

    /// The same with what a tab Today has to know besides.
    pub fn sources(&self) -> Vec<today::Source<'_>> {
        let source = |known: &Known| {
            let hidden = self.source(&known.machine)?.hidden.as_slice();
            let place = self.place_name(&known.machine, &known.slug);
            Some((place, hidden))
        };
        let known = self.known().into_iter();
        known
            .filter_map(|known| source(known).map(|(place, hidden)| today::Source { known, place, hidden }))
            .collect()
    }

    /// The time on the clock of a machine.
    pub fn now_of(&self, machine: &SharedString) -> Option<f64> {
        self.known.iter().filter(|it| it.machine == *machine).find_map(Known::now)
    }

    pub fn source(&self, machine: &SharedString) -> Option<&Source> {
        self.machines.iter().map(|it| &it.source).find(|it| it.id == *machine)
    }

    /// The machines whose Hermes has boards.
    pub fn with_boards(&self) -> Vec<SharedString> {
        let machines = self.machines.iter().filter(|it| it.has_board == Some(true));
        machines.map(|it| it.source.id.clone()).collect()
    }

    /// The names of the machine and of the board of a task, as far as there are several.
    pub fn place_name(&self, machine: &SharedString, slug: &str) -> Option<SharedString> {
        let boards = self.machines.iter().find(|it| it.source.id == *machine).map(|it| &it.boards.list)?;
        let board = boards.iter().filter(|_| boards.len() > 1).find(|(it, _)| it == slug);
        let names = self.machine_name(machine).into_iter().chain(board.map(|(_, name)| name.clone()));
        let names = names.map(|it| it.to_string()).collect::<Vec<_>>().join(" · ");
        (!names.is_empty()).then(|| names.into())
    }

    /// What a tab Today says if there is no board at all.
    pub fn without_boards(&self) -> Option<Instead> {
        if self.known.is_empty() { instead(&self.machines) } else { None }
    }

    /// Why the tasks of a machine can be old or missing, one line for each.
    pub fn notes(&self) -> Vec<String> {
        let note = |machine: &Machine| {
            let others = self.others.iter().filter(|it| it.source.id == machine.source.id);
            machine.note().or_else(|| others.into_iter().find_map(Machine::note))
        };
        self.machines.iter().filter_map(note).collect()
    }

    /// Whether the first answers about the boards are still to come: all cards, and why the blocked ones are blocked.
    pub fn is_first_look(&self) -> bool {
        let is_open =
            |it: &&Machine| it.source.session.is_some() && it.error.is_none() && it.has_board != Some(false);
        let is_loading = |it: &Machine| {
            let known =
                self.known.iter().find(|known| known.machine == it.source.id && known.slug == it.slug());
            known.is_none_or(Known::is_first_look)
        };
        self.machines.iter().chain(&self.others).filter(is_open).any(is_loading)
    }
}
