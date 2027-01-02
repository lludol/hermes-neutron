//! Puts results of routines into the archive of Hermes, one or all that are read, and brings them back. Nothing is lost
//! with it, so there is no question. What may go is decided in `clean.rs`, for this and for a deletion.

use super::{
    Inbox, InboxEvent, Machine, UPDATE_DELAY,
    clean::{
        HasDraft, Kept, Outcome, Reply, Terms, What, Work, by_place, is_gone, look_again, look_once_more,
        report,
    },
    mail::Item,
};
use crate::{
    api::{Change, Refusal, Session},
    chat::ChatKey,
    ids::ProfileId,
    sidebar,
};
use gpui::{App, AppContext, AsyncApp, Context, SharedString, WeakEntity};
use std::{rc::Rc, time::Duration};

/// What the app does with results.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Act {
    Delete,
    Archive,
    Restore,
}

impl Act {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Delete => "delete",
            Self::Archive => "archive",
            Self::Restore => "bring back",
        }
    }

    pub fn done(self) -> &'static str {
        match self {
            Self::Delete => "deleted",
            Self::Archive => "archived",
            Self::Restore => "brought back",
        }
    }

    /// Whether it was done with a result, from a list that came later.
    pub fn is_done(self, item: &Item, list: &[Item]) -> bool {
        match self {
            Self::Delete | Self::Archive => is_gone(item, list),
            Self::Restore => list.iter().any(|it| it.key == item.key),
        }
    }
}

/// What Hermes said to one change.
#[derive(Debug, PartialEq)]
enum Said {
    Done,
    Refused(String),
    /// It may have done it.
    Unclear,
}

impl Said {
    fn read(answer: Result<Change, anyhow::Error>) -> Self {
        match answer {
            Ok(Ok(())) => Self::Done,
            // It can fail after it was done.
            Ok(Err(why))
                if ["owner_un", "storage_unavailable", "error 5"].iter().any(|it| why.starts_with(it)) =>
            {
                Self::Unclear
            }
            Ok(Err(why)) => Self::Refused(sidebar::reason(&why)),
            // Nothing is sent without a login.
            Err(error) if error.is::<Refusal>() => Self::Refused(error.to_string()),
            Err(_) => Self::Unclear,
        }
    }
}

/// What became of results.
#[derive(Debug, Default, PartialEq)]
struct Moved {
    done: Vec<Item>,
    kept: Vec<Kept>,
    /// Those that failed for the same reason are together.
    failed: Vec<(String, Vec<Item>)>,
}

impl Moved {
    fn fail(&mut self, why: String, items: impl IntoIterator<Item = Item>) {
        match self.failed.iter_mut().find(|(it, _)| *it == why) {
            Some((_, failed)) => failed.extend(items),
            None => self.failed.push((why, items.into_iter().collect())),
        }
    }
}

/// Changes one result after another, and each once at most. `refuse` says right before whether one has to stay. After an
/// answer that got lost, `look` finds out whether it was done, or why that isn't known. Then the others aren't sent if it
/// wasn't, since each of them could wait as long.
async fn move_each(
    items: Vec<Item>,
    refuse: impl Fn(&Item) -> Option<Kept>,
    send: impl AsyncFn(&Item) -> Said,
    look: impl AsyncFn(&Item) -> Option<String>,
) -> Moved {
    let mut moved = Moved::default();
    let mut items = items.into_iter();
    while let Some(item) = items.next() {
        if let Some(why) = refuse(&item) {
            moved.kept.push(why);
            continue;
        }
        match send(&item).await {
            Said::Done => moved.done.push(item),
            Said::Refused(why) => moved.fail(why, [item]),
            Said::Unclear => match look(&item).await {
                None => moved.done.push(item),
                Some(why) => {
                    moved.fail(why, [item]);
                    let others = items.by_ref().collect::<Vec<_>>();
                    if !others.is_empty() {
                        moved.fail("Hermes did not answer, so the app stopped there.".into(), others);
                    }
                }
            },
        }
    }
    moved
}

/// What is said of results that are in the archive now. There is no `name` if they were all that are read.
fn said(name: Option<&str>, count: usize, has_problems: bool) -> Option<String> {
    match (name, count) {
        (Some(_), 0) => None,
        (Some(name), _) => Some(format!("Archived “{name}”.")),
        (None, 0) => (!has_problems).then(|| "There is nothing to archive.".into()),
        (None, 1) => Some("Archived 1 result.".into()),
        (None, count) => Some(format!("Archived {count} results.")),
    }
}

/// Each profile can have a Hermes of its own, so only its own list counts.
fn can_archive(machines: &[Machine], key: &ChatKey) -> bool {
    let boxes = machines.iter().filter(|machine| machine.id == key.machine).flat_map(|it| &it.boxes);
    boxes.into_iter().any(|mailbox| mailbox.profile == key.profile && mailbox.can_archive)
}

impl Inbox {
    /// Whether a result leaves the list if it is archived. It stays so while its connection is lost.
    pub(super) fn can_archive(&self, key: &ChatKey) -> bool {
        can_archive(&self.machines, key)
    }

    /// Whether there is a read result that can be archived now.
    pub(super) fn can_archive_any(&self) -> bool {
        self.read_items().any(|item| self.is_connected(&item.key.machine) && self.can_archive(&item.key))
    }

    /// Archives one result, or all that “Delete read results…” would take.
    pub fn archive(
        &mut self,
        what: &What,
        has_draft: impl Fn(&ChatKey, &App) -> bool + 'static,
        cx: &mut Context<Self>,
    ) {
        let (items, terms): (Vec<_>, _) = match what {
            What::One(key) => {
                let item = self.rows.iter().filter(|item| item.key == *key).cloned().collect();
                (item, Terms { unread: true, replies: true, draft: true })
            }
            What::Read => {
                let items = self.read_items().filter(|item| self.can_archive(&item.key));
                (items.cloned().collect(), Terms::default())
            }
        };
        let name = items.first().filter(|_| *what != What::Read).map(|item| item.name.clone());
        self.move_results(Act::Archive, items, terms, name, Rc::new(has_draft), cx);
    }

    /// Brings back what was archived last.
    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        let items = self.undo.clone();
        let name = items.first().filter(|_| items.len() == 1).map(|item| item.name.clone());
        self.move_results(Act::Restore, items, Terms::default(), name, Rc::new(|_, _| false), cx);
    }

    /// The user took a chat back from the archive, which can be a result. Then the list shows it at once, and there is
    /// nothing to undo for it.
    pub fn restored(&mut self, key: &ChatKey, cx: &mut Context<Self>) {
        if self.undo.iter().any(|item| item.key == *key) {
            self.undo.retain(|item| item.key != *key);
            if self.undo.is_empty() {
                self.forget_notices();
            }
        }
        if self.is_on(&key.machine) {
            self.ask(&key.machine, &key.profile, Duration::ZERO, cx);
        }
        cx.notify();
    }

    fn move_results(
        &mut self,
        act: Act,
        items: Vec<Item>,
        terms: Terms,
        name: Option<SharedString>,
        has_draft: HasDraft,
        cx: &mut Context<Self>,
    ) {
        if self.work.is_some() || items.is_empty() {
            return;
        }
        let work = if act == Act::Archive { Work::Archiving } else { Work::Restoring };
        self.begin(work(0, items.len()), cx);
        cx.spawn(async move |this, cx| {
            let (mut done, mut failed, mut outcomes) = (Vec::new(), Vec::new(), Vec::new());
            let places = by_place(items.iter().map(|item| item.key.clone()).collect());
            let places = places.into_iter().flat_map(|(id, places)| {
                places.into_iter().map(move |(profile, keys)| (id.clone(), profile, keys))
            });
            for (id, profile, keys) in places {
                let Ok(place) = this.read_with(cx, |this, cx| this.place(&id, &profile, cx)) else { return };
                let mine = items.iter().filter(|item| keys.contains(&item.key)).cloned().collect();
                let (moved, outcome) =
                    move_in(act, &this, (&id, &profile), mine, terms, &has_draft, cx).await;
                done.extend(moved.done);
                failed.extend(moved.failed.into_iter().flat_map(|(_, items)| items));
                outcomes.push((place, outcome));
            }
            this.update(cx, |this, cx| {
                this.work = None;
                let lines = report(act, name.as_deref(), &outcomes);
                if act == Act::Archive
                    && let Some(text) = said(name.as_deref(), done.len(), lines.iter().any(|(_, it)| *it))
                {
                    this.say(text, false);
                }
                lines.into_iter().for_each(|(line, is_error)| this.say(line, is_error));
                // What didn't come back can be tried again with another click.
                this.undo = if act == Act::Archive { done } else { failed };
                this.read_seen(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Hermes has archived results of a profile, or brought them back.
    fn moved(
        &mut self,
        act: Act,
        (id, profile): (&SharedString, &ProfileId),
        moved: &Moved,
        cx: &mut Context<Self>,
    ) {
        let keys = moved.done.iter().map(|item| item.key.clone()).collect::<Vec<_>>();
        if keys.is_empty() {
            // The list may be old.
            if !moved.failed.is_empty() {
                self.ask(id, profile, UPDATE_DELAY, cx);
            }
            return;
        }
        match act {
            Act::Restore => _ = self.ask(id, profile, Duration::ZERO, cx),
            _ => self.leave_list(id, profile, &keys, cx),
        }
        cx.emit(InboxEvent::Moved { keys, is_archived: act == Act::Archive });
    }
}

/// Changes results of one profile. Those of others go on if this fails.
async fn move_in(
    act: Act,
    this: &WeakEntity<Inbox>,
    (id, profile): (&SharedString, &ProfileId),
    items: Vec<Item>,
    terms: Terms,
    has_draft: &HasDraft,
    cx: &mut AsyncApp,
) -> (Moved, Outcome) {
    let keys = items.iter().map(|item| item.key.clone()).collect::<Vec<_>>();
    let looked = match act {
        Act::Restore => restorer(this, id, profile, cx).map(|session| (session, items.clone(), Vec::new())),
        _ => look_once_more(act, this, (id, profile), &keys, terms, has_draft, cx).await,
    };
    let (session, chosen, mut kept) = match looked {
        Ok(looked) => looked,
        Err(outcome) => {
            let failed = vec![(String::new(), items)];
            return (Moved { failed, ..Moved::default() }, outcome);
        }
    };
    let app = &*cx;
    // With many, the last ones wait for a while, and the list goes on meanwhile.
    let refuse = |item: &Item| {
        if act == Act::Restore {
            return None;
        }
        let refusal = this.read_with(app, |this, cx| {
            let now = this.rows.iter().find(|it| it.key == item.key);
            terms.refuse(now, Reply::No, has_draft(&item.key, cx))
        });
        refusal.unwrap_or(Some(Kept::Gone))
    };
    let send = async |item: &Item| {
        let (session, key) = (session.clone(), item.key.clone());
        let change = move || session.run(|client| client.archive(&key.profile, &key.id, act == Act::Archive));
        let answer = app.background_spawn(async move { change() }).await;
        let count = |this: &mut Inbox, cx: &mut Context<Inbox>| {
            if let Some((Work::Archiving(done, _) | Work::Restoring(done, _), _)) = &mut this.work {
                *done += 1;
            }
            cx.notify();
        };
        this.update(&mut app.clone(), count).ok();
        Said::read(answer)
    };
    let look = async |item: &Item| {
        let item = std::slice::from_ref(item);
        look_again(act, this, id, profile, item, &mut app.clone()).await.1
    };
    let moved = move_each(chosen, refuse, send, look).await;
    this.update(cx, |this, cx| this.moved(act, (id, profile), &moved, cx)).ok();
    kept.extend(&moved.kept);
    let failed = moved.failed.iter().map(|(why, items)| (why.clone(), items.len())).collect();
    (moved, Outcome { kept, failed, ..Outcome::default() })
}

/// What brings results back, or why that can't be done now.
fn restorer(
    this: &WeakEntity<Inbox>,
    id: &SharedString,
    profile: &ProfileId,
    cx: &AsyncApp,
) -> Result<Session, Outcome> {
    let found = this.read_with(cx, |this, _| {
        let name = this.machines.iter().find(|machine| machine.id == *id).map(|it| it.name.clone());
        (this.changer(Act::Restore, id), name.unwrap_or_default())
    });
    match found {
        Ok((Some((_, session)), _)) => Ok(session),
        Ok((None, name)) => Err(Outcome { away: Some((name, profile.clone())), ..Outcome::default() }),
        Err(_) => Err(Outcome::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{Mailbox, mail::parse},
        *,
    };
    use futures::executor::block_on;
    use gpui::Task;
    use serde_json::json;
    use std::cell::RefCell;

    fn item(id: &'static str) -> Item {
        let answer = json!({"items": [{"session_id": id, "job_name": id.to_uppercase(), "job_id": "j",
            "delivered_at": 5.}]});
        parse(&"m".into(), &"work".into(), &answer).remove(0)
    }

    fn ids(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| &*item.key.id).collect()
    }

    fn refused(why: &str) -> Said {
        Said::Refused(why.into())
    }

    /// Changes the results a to e, and returns what became of them with what went out.
    fn run(
        refuse: impl Fn(&str) -> Option<Kept>,
        answer: impl Fn(&str) -> Said,
        look: Option<&str>,
    ) -> (Moved, String) {
        let sent = RefCell::new(String::new());
        let items = ["a", "b", "c", "d", "e"].map(item).to_vec();
        let send = async |item: &Item| {
            sent.borrow_mut().push_str(&item.key.id);
            answer(&item.key.id)
        };
        let moved =
            block_on(move_each(items, |item| refuse(&item.key.id), send, async |_| look.map(str::to_owned)));
        (moved, sent.into_inner())
    }

    #[test]
    fn only_a_profile_that_can_archive_offers_it() {
        let mut boxes = vec![Mailbox::new("work".into()), Mailbox::new("home".into())];
        boxes[0].can_archive = true;
        let machine = Machine {
            id: "m".into(),
            name: "M".into(),
            gateway: None,
            session: None,
            has_inbox: Some(true),
            can_delete: Some(true),
            is_probed: true,
            probing: Task::ready(()),
            boxes,
        };
        let mut key = item("a").key;
        let machines = [machine];
        assert!(can_archive(&machines, &key));
        key.profile = "home".into();
        assert!(!can_archive(&machines, &key));
        (key.profile, key.machine) = ("work".into(), "other".into());
        assert!(!can_archive(&machines, &key));
    }

    #[test]
    fn goes_on_after_a_refusal() {
        let (moved, sent) = run(|_| None, |_| Said::Done, None);
        assert_eq!((ids(&moved.done), &*sent), (vec!["a", "b", "c", "d", "e"], "abcde"));
        assert!(moved.failed.is_empty() && moved.kept.is_empty());

        let answer = |id: &str| match id {
            "b" | "d" => refused("No."),
            "e" => refused("Busy."),
            _ => Said::Done,
        };
        let (moved, sent) = run(|_| None, answer, None);
        assert_eq!((ids(&moved.done), &*sent), (vec!["a", "c"], "abcde"));
        let failed = moved.failed.iter().map(|(why, items)| (&**why, ids(items))).collect::<Vec<_>>();
        assert_eq!(failed, [("No.", vec!["b", "d"]), ("Busy.", vec!["e"])]);
    }

    #[test]
    fn what_changed_meanwhile_is_not_sent() {
        let refuse = |id: &str| (id == "c").then_some(Kept::Unread);
        let (moved, sent) = run(refuse, |_| Said::Done, None);
        assert_eq!(
            (ids(&moved.done), moved.kept, &*sent),
            (vec!["a", "b", "d", "e"], vec![Kept::Unread], "abde")
        );
    }

    #[test]
    fn a_lost_answer_is_looked_up_and_never_sent_again() {
        let answer = |id: &str| if id == "b" { Said::Unclear } else { Said::Done };
        // The list says that it worked, so the others follow.
        let (moved, sent) = run(|_| None, answer, None);
        assert_eq!((moved.done.len(), moved.failed.len(), &*sent), (5, 0, "abcde"));
        // It didn't, or nobody knows.
        let (moved, sent) = run(|_| None, answer, Some("Still there."));
        assert_eq!((ids(&moved.done), &*sent), (vec!["a"], "ab"));
        let failed = moved.failed.iter().map(|(why, items)| (&**why, ids(items))).collect::<Vec<_>>();
        let stopped = "Hermes did not answer, so the app stopped there.";
        assert_eq!(failed, [("Still there.", vec!["b"]), (stopped, vec!["c", "d", "e"])]);
    }

    #[test]
    fn knows_what_an_answer_means() {
        let no = |why: &str| Said::read(Ok(Err(why.into())));
        assert_eq!(Said::read(Ok(Ok(()))), Said::Done);
        assert_eq!(no("permission_denied"), refused("Another login owns it."));
        assert_eq!(no("session_busy"), refused("Hermes works in it. Stop it first."));
        for why in ["error 502", "owner_unreachable", "owner_unavailable: starting", "storage_unavailable"] {
            assert_eq!(no(why), Said::Unclear, "{why}");
        }
        assert_eq!(Said::read(Err(anyhow::anyhow!("Can't reach Hermes: timeout"))), Said::Unclear);
    }

    #[test]
    fn a_later_list_says_whether_it_was_done() {
        let (a, b) = (item("a"), item("b"));
        let both = [a.clone(), b.clone()];
        assert!(Act::Archive.is_done(&a, std::slice::from_ref(&b)) && !Act::Archive.is_done(&a, &both));
        assert!(Act::Restore.is_done(&a, &both) && !Act::Restore.is_done(&a, &[b]));
    }

    #[test]
    fn says_what_was_archived_and_what_was_not() {
        assert_eq!(said(Some("News"), 1, false).unwrap(), "Archived “News”.");
        assert_eq!(said(Some("News"), 0, true), None);
        assert_eq!(said(None, 1, false).unwrap(), "Archived 1 result.");
        assert_eq!(said(None, 12, true).unwrap(), "Archived 12 results.");
        assert_eq!(said(None, 0, false).unwrap(), "There is nothing to archive.");
        assert_eq!(said(None, 0, true), None);

        let outcome = |kept: &[Kept], failed: &[(&str, usize)]| {
            let failed = failed.iter().map(|(why, count)| ((*why).to_owned(), *count)).collect();
            vec![("work".to_owned(), Outcome { kept: kept.to_vec(), failed, ..Outcome::default() })]
        };
        assert_eq!(
            report(Act::Archive, None, &outcome(&[Kept::Replied], &[("No.", 2), ("Busy.", 1)])),
            [
                ("Couldn't archive 2 results of work. No.".to_owned(), true),
                ("Couldn't archive 1 result of work. Busy.".to_owned(), true),
                ("These stayed: 1 that you replied to.".to_owned(), false),
            ]
        );
        let one = |act, outcome: Vec<_>| report(act, Some("News"), &outcome).remove(0).0;
        assert_eq!(one(Act::Archive, outcome(&[], &[("No.", 1)])), "Couldn't archive “News”. No.");
        assert_eq!(one(Act::Restore, outcome(&[], &[("No.", 1)])), "Couldn't bring back “News”. No.");
        let running = one(Act::Archive, outcome(&[Kept::Running], &[]));
        assert_eq!(running, "“News” wasn't archived. It still runs.");
    }
}
