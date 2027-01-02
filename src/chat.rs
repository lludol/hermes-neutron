//! The open chat: its messages, what Hermes does now, its questions, and the composer.

mod access;
mod answer;
mod background;
mod boxed;
pub mod cards;
mod command;
mod connection;
mod context;
mod dm;
mod doubt;
mod entry;
mod files_at;
mod find;
mod follow;
mod goal;
mod goal_form;
pub mod guard;
pub mod kanban;
mod limits;
mod model;
mod pieces;
mod prompt;
mod queue;
mod read;
mod recall;
mod reply;
pub mod resend;
mod retry;
mod rewrite;
mod run;
mod saved;
mod schedule;
mod send;
mod side;
mod sign_in;
mod space;
pub mod task_answer;
mod todo;
mod voice;
mod waiting;
mod warning;
mod worker;

use crate::{
    agents::{AgentKey, Faces, Talk},
    ago::now,
    api::Session,
    attachment::{self, Attachment, Read, from_paths, readable_size},
    commands, device,
    files::{Files, Sounds as _},
    find::{Finder, Searched},
    gateway::{Gateway, Subscription},
    history::History,
    ids::{AdmissionId, ChatId, ProfileId, RequestId, SubmissionId},
    limits::{Limits, Why},
    models::{Catalog, ModelPicker, Selection},
    preferences::Preferences,
    projects::Home,
    quote::Quote,
    refs::{self, Kept},
    routines::RoutineRef,
    secret::Fields,
    sign_ins::SignIns,
    store,
    theme::{Theme, icon_slot, loader, message_box, paperclip_icon, stop_icon},
    transcript::{self, Change, Event, Item, Phase, Transcript},
    voice::{Dictates, ReadsAloud, Speech, Voice},
    warnings::Warnings,
    work,
};
pub use access::{MOVED, is_hidden, visible};
use answer::AnswerBox;
pub use answer::{Unsent, joined};
use anyhow::Result;
use background::Background;
use cards::{card_area, card_id, least_height, scroll_box};
use command::Fate;
pub use context::Line;
use entry::Question;
pub use entry::{Reply, ReplyPart, reply_text};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, EventEmitter, ExternalPaths, Pixels, Rems, SharedString,
    StyleRefinement, Task, WeakEntity, Window, div, img, prelude::*, px, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Escape, InputEvent, TextareaState},
    message_scroller::{MessageScroller, MessageScrollerState},
};
use guard::Look;
pub use pieces::{
    Buttons, UnsentCard, card, chip, code, code_box, column, elapsed, failure, remove, user_message,
};
pub use read::Page;
use resend::Resends;
use rewrite::Editing;
use send::Source;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use space::{BELOW, STATUS};
use space::{Share, Wants};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::Deref,
    sync::Arc,
    time::{Duration, Instant},
};
use task_answer::TaskAnswer;

/// A small button is this high, and as wide if it has only an icon.
const BUTTON: Rems = rems(1.5);

/// The space between the buttons below the text.
const GAP: Rems = rems(0.25);

/// How wide the button of the model is when only its sign is there.
const MODEL_SIGN: Rems = rems(1.875);

/// Two machines or two profiles can have a chat with the same id.
pub type ChatKey = Key<ChatId>;

/// What names a chat, or something else of a profile.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Key<Id> {
    pub machine: SharedString,
    pub profile: ProfileId,
    /// It is empty for what Hermes doesn't have yet.
    pub id: Id,
}

/// The machine, the profile and the id, for what is the same for all kinds of keys.
pub type Parts<'a> = (&'a SharedString, &'a ProfileId, &'a str);

impl<Id: Deref<Target = str>> Key<Id> {
    pub fn parts(&self) -> Parts<'_> {
        (&self.machine, &self.profile, &self.id)
    }

    pub fn is_new(&self) -> bool {
        self.id.is_empty()
    }
}

/// A chat that can be opened.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatRef {
    pub key: ChatKey,
    pub title: SharedString,
}

/// What Hermes does in a chat.
/// The later ones matter more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Idle,
    /// Only commands still run in the background. A server can do so forever.
    Running,
    /// The turn or a subagent goes on.
    Working,
    /// Hermes waits for the user.
    Waiting,
}

pub enum ChatEvent {
    /// Hermes made the new chat, which now has a key.
    Created,
    /// The turn is over, and nothing waits to be sent.
    Finished,
    Failed,
    /// Hermes waits for the user.
    Asks,
    /// Hermes asks for this computer, with the question of this id.
    AsksForComputer(RequestId),
    /// The user wrote something.
    Sent,
    /// A message may not have reached Hermes, and is where the user writes again.
    NotSent,
    /// Hermes answered a question on the side, or couldn't.
    AnsweredAside,
    /// The chat was read, or its access to this computer changed.
    Changed,
    OpenRoutine(RoutineRef),
    /// The user wants to see the chat that worked on a task.
    OpenChat(ChatRef),
    /// The user wants a new chat about this task, with what is written here.
    AskAboutTask(Entity<TaskAnswer>),
    /// The user undid a routine here, which Hermes doesn't announce for each profile.
    RoutinesChanged,
    /// The user typed a command for something outside of the chat.
    Wants(Wish),
}

/// What a command in a chat does with the rest of the app.
pub enum Wish {
    /// A new chat of the same profile.
    NewChat,
    /// The page of the usage.
    Usage,
    /// Another name for the chat. If it is empty, the app asks for it.
    Rename(String),
}

/// What the text of a message is if the user only adds images.
const IMAGE_QUESTION: &str = "What do you see in this image?";

pub struct ChatView {
    pub key: ChatKey,
    title: SharedString,
    /// It is the one chat of an agent, which is known by the profile and not by an id.
    is_permanent: bool,
    /// Hermes doesn't say whether the agent has one yet.
    is_unsure: bool,
    gateway: Option<Arc<Gateway>>,
    /// Why there is no connection.
    problem: Option<SharedString>,
    /// The gateway's name for the chat, which can differ from the one in the list.
    session_id: ChatId,
    /// A message that is being sent has it too, and is sent even if the user leaves the chat meanwhile.
    subscription: Option<Arc<Subscription>>,
    /// Names the request that makes a new chat, so that a second try doesn't make another one.
    creation: String,
    /// The project that a new chat starts in.
    home: Option<Home>,
    /// A message is on its way whose chat has to be made or whose files have to be uploaded first.
    is_preparing: bool,
    /// How many messages are on their way that are only here until Hermes says that it has them. Those that are sent in
    /// the place of another one have a copy on the disk.
    sending: usize,
    /// The last one that went back to where the user writes.
    returned: Option<Returned>,
    transcript: Transcript,
    /// Formatted replies, by their entry's key.
    replies: HashMap<u64, Reply>,
    /// The user's messages as they are drawn, by their entry's key.
    questions: HashMap<u64, Question>,
    /// The entry that was drawn last.
    drawn: usize,
    /// Formats the replies above the drawn ones.
    formatting_above: Option<Task<()>>,
    /// The reply that Hermes writes in now.
    open_reply: Option<u64>,
    files: Entity<Files>,
    session: Option<Session>,
    /// What goes with the next message.
    attachments: Vec<Attachment>,
    /// How many times files are being read to be attached.
    attaching: usize,
    /// Why files couldn't be attached.
    attach_error: Option<SharedString>,
    /// Files of an earlier message that go with the next one too. Hermes has them.
    kept: Vec<Kept>,
    /// The message that the next one answers.
    quote: Option<Quote>,
    /// The one that the user went to from its answer.
    marked: reply::Marked,
    editing: Option<Editing>,
    finder: Option<Finder>,
    /// What it may do on this computer, if the user lets it use that.
    access: Option<device::Access>,
    /// The card of what Hermes asks first.
    asked: Option<Entity<Look>>,
    /// Why the chat can't use this computer.
    access_error: Option<SharedString>,
    /// Why the last message couldn't be changed.
    rewrite_error: Option<SharedString>,
    /// Hermes didn't say whether it has forgotten a message, which was to be sent again. The next rows do.
    has_no_answer: bool,
    /// The copy of a message that went back to where the user writes, by its id.
    taken_back: Option<SubmissionId>,
    /// Finds out what became of the message that the app has a copy of.
    looking: Option<Task<()>>,
    /// The failure that the chat stopped at, as it is drawn.
    card: Option<retry::Card>,
    /// The same if a new sign-in is what is missing.
    renewal: Option<sign_in::Renewal>,
    /// Keeps the time until a limit ends right.
    card_timer: Option<Task<()>>,
    /// How many times it became another one.
    card_changes: usize,
    card_look: Option<Entity<Look>>,
    /// Hermes was asked for the names of the providers.
    has_asked_names: bool,
    /// Who began the chat, which matters for its first message.
    origin: run::Origin,
    finding: Option<Task<()>>,
    queue_error: Option<SharedString>,
    /// Hermes is being told that the user has seen the lost turn.
    is_dismissing: bool,
    /// The messages in the queue that show their whole text, by their submission.
    open_queued: HashSet<SubmissionId>,
    /// The messages in the queue that are being cancelled, by their id.
    cancelling: HashSet<AdmissionId>,
    /// Those that are being handed to the running turn, by their id.
    pushing: HashSet<AdmissionId>,
    /// Why one wasn't, for a moment, with what takes it away.
    push_note: Option<(SharedString, Task<()>)>,
    model: Selection,
    catalog: Option<Arc<Catalog>>,
    picker: Option<Entity<ModelPicker>>,
    /// Entries whose details are shown.
    expanded: HashSet<u64>,
    /// The messages to other agents that are unfolded, by the ids of their calls.
    open_asked: HashSet<String>,
    /// What is known of the tasks among them.
    tasks: kanban::Tasks,
    /// The task that the chat was made for.
    worker: worker::Worker,
    /// The boxes around notices and their answers that show only the notices.
    folds: boxed::Folds,
    scroller: Entity<MessageScrollerState>,
    messages: Entity<Messages>,
    /// Since when the first messages wait until their text is formatted.
    formatting: Option<Instant>,
    ticking: Option<Task<()>>,
    /// What Hermes did when the messages were drawn last, and whether a turn was lost.
    last_phase: (Phase, bool, bool),
    loading: Loading,
    /// Whether Hermes says something else about it.
    doubt: doubt::Doubt,
    /// The next time that the chat is read, only what is new is added: `ChatView::goes_on`.
    goes_on: bool,
    /// The stored rows that are shown, as long as nothing else is.
    shown: Option<Page>,
    /// Events that came while the chat was being read.
    early: Vec<Event>,
    heard: Heard,
    older: Option<String>,
    /// Why older rows couldn't be read.
    older_error: Option<SharedString>,
    is_reading: bool,
    reading: Task<()>,
    composer: Entity<TextareaState>,
    answer_box: AnswerBox,
    /// Where Up has brought the user among the earlier messages.
    recall: recall::Recall,
    /// The list that an `@` opens.
    files_at: files_at::FileList,
    /// The list that a `/` opens, and what it runs.
    commands: command::Commands,
    /// Choices picked for a question that takes more than one.
    picks: BTreeSet<usize>,
    /// The new routines that the user doesn't want, each with the id of its prompt. So they stay when the
    /// prompt comes again, and count for no other one.
    unticked: BTreeSet<(RequestId, u64)>,
    /// The prompt whose answer is on its way.
    answering: Option<RequestId>,
    /// Where the user types what the first prompt asks for, if that is secret.
    fields: Option<Entity<Fields>>,
    /// What the user did on the card that connects apps.
    connecting: connection::Connecting,
    is_stopping: bool,
    /// What goes on besides the turn.
    background: Background,
    /// The subagents that the user looks at.
    follow: follow::Follow,
    /// The to-do list of Hermes.
    plan: todo::Plan,
    /// How full its context is.
    context: context::State,
    /// What is known of the routines that Hermes changed here.
    saves: saved::Saves,
    /// What the user asks besides the messages.
    side: side::Side,
    /// What Hermes goes on with by itself.
    goals: goal::Goals,
    /// What the user dictates, and what is read aloud.
    speech: Speech,
    /// How high its parts were, which decides how high they can get.
    sizes: space::Drawn,
    /// How many lines the message box has at most now.
    rows: usize,
}

/// A message that went back to where the user writes, since its receipt didn't come.
struct Returned {
    submission: SubmissionId,
    text: String,
    /// The keys of its files.
    files: Vec<String>,
    kept: Vec<Kept>,
    quote: Option<Quote>,
    /// Hermes has it among its rows.
    is_stored: bool,
}

impl Returned {
    fn is_same(&self, text: &str, files: &[Attachment], kept: &[Kept], quote: &Option<Quote>) -> bool {
        let is_same = *text == self.text && self.kept == kept && self.quote == *quote;
        is_same && files.iter().map(|it| &it.key).eq(&self.files)
    }
}

#[derive(PartialEq)]
enum Loading {
    Busy,
    Done,
    Failed(SharedString),
}

/// The last event of a chat that this app has seen: the count that it belongs to, and its number there.
type Heard = Option<(String, u64)>;

impl ChatView {
    pub fn new(chat: ChatRef, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ChatRef { key, title } = chat;
        let composer =
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, space::MOST_ROWS).submit_on_enter(true));
        cx.subscribe_in(&composer, window, |this, composer, event, window, cx| match event {
            InputEvent::PressEnter { secondary, shift } if *secondary || !shift => this.submit(window, cx),
            InputEvent::Focus => this.load_history(cx),
            InputEvent::Change => {
                this.stop_waiting_for_history();
                // An earlier message that Up brought back wasn't typed.
                let is_typed = !this.recall.shows(&composer.read(cx).value());
                this.look_for_file(is_typed, cx);
                this.look_for_command(is_typed, cx);
            }
            InputEvent::Blur => {
                this.stop_waiting_for_history();
                this.files_at.close();
                this.commands.left();
                cx.notify();
            }
            _ => {}
        })
        .detach();
        // It doesn't say when only the cursor moves.
        cx.observe(&composer, |this, _, cx| {
            this.look_for_file(false, cx);
            this.look_for_command(false, cx);
            this.keep_task(cx);
        })
        .detach();
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let this = cx.weak_entity();
        let messages = cx.new(|_| Messages { chat: this });
        cx.observe(&scroller, |this, _, cx| {
            // The scroller is no view, so what it says doesn't reach the cached one that shows it.
            this.messages.update(cx, |_, cx| cx.notify());
            // The user may have come back to the end, where stale rows can be replaced.
            this.repair(cx);
        })
        .detach();
        let files = cx.new(|cx| Files::new(key.clone(), cx));
        let mut transcript = Transcript::default();
        let folds = boxed::Folds::take(&key, &mut transcript, cx);
        cx.observe(&files, |this, _, cx| this.redraw(cx)).detach();
        cx.observe_global::<Preferences>(|this, cx| {
            // The steps take space or not, and the text may have another size.
            this.replies.values().for_each(|reply| reply.heights.borrow_mut().forget_all());
            this.plan.forget_heights();
            this.tasks.forget_heights();
            this.side.forget_heights();
            this.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
            cx.notify();
        })
        .detach();
        // The text keeps the colors of the hits.
        cx.observe_global::<Theme>(|this, cx| this.mark_hits(cx)).detach();
        cx.observe_global_in::<History>(window, |this, window, cx| this.recall_arrived(window, cx)).detach();
        cx.observe_self(|this, cx| this.update_card(cx)).detach();
        cx.observe_window_activation(window, |this, window, _| this.back_from_browser(window)).detach();
        cx.observe_global::<Resends>(|this, cx| this.copy_changed(cx)).detach();
        let limits = Limits::of(cx);
        cx.observe(&limits, |_, _, cx| cx.notify()).detach();
        let sign_ins = SignIns::of(cx);
        cx.observe(&sign_ins, |_, _, cx| cx.notify()).detach();
        let warnings = Warnings::of(cx);
        cx.observe(&warnings, |_, _, cx| cx.notify()).detach();
        cx.observe_global::<Voice>(|this, cx| this.follow_offer(cx)).detach();
        cx.observe_global::<Faces>(|this, cx| this.redraw(cx)).detach();
        // What the user made of a waiting message is only here until it is saved.
        cx.on_release(|this, cx| {
            this.keep_edit(cx);
            let place = this.place();
            Warnings::of(cx).update(cx, |all, cx| all.forget(&place, cx));
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            this.keep_edit(cx);
            store::finish()
        })
        .detach();
        Self {
            session_id: key.id.clone(),
            key,
            title,
            is_permanent: false,
            is_unsure: false,
            gateway: None,
            problem: None,
            subscription: None,
            creation: uuid::Uuid::new_v4().to_string(),
            home: None,
            is_preparing: false,
            sending: 0,
            returned: None,
            transcript,
            replies: HashMap::new(),
            questions: HashMap::new(),
            drawn: 0,
            formatting_above: None,
            open_reply: None,
            files,
            session: None,
            attachments: Vec::new(),
            attaching: 0,
            attach_error: None,
            kept: Vec::new(),
            quote: None,
            marked: None,
            editing: None,
            finder: None,
            access: None,
            asked: None,
            card_look: None,
            card_changes: 0,
            access_error: None,
            rewrite_error: None,
            has_no_answer: false,
            taken_back: None,
            looking: None,
            card: None,
            renewal: None,
            card_timer: None,
            has_asked_names: false,
            origin: run::Origin::default(),
            finding: None,
            queue_error: None,
            is_dismissing: false,
            open_queued: HashSet::new(),
            cancelling: HashSet::new(),
            pushing: HashSet::new(),
            push_note: None,
            model: Selection::default(),
            catalog: None,
            picker: None,
            expanded: HashSet::new(),
            open_asked: HashSet::new(),
            tasks: kanban::Tasks::default(),
            worker: worker::Worker::new(cx),
            folds,
            scroller,
            messages,
            formatting: None,
            ticking: None,
            last_phase: (Phase::Idle, false, false),
            loading: Loading::Busy,
            doubt: doubt::Doubt::default(),
            goes_on: false,
            shown: None,
            early: Vec::new(),
            heard: None,
            older: None,
            older_error: None,
            is_reading: false,
            reading: Task::ready(()),
            composer,
            answer_box: AnswerBox::default(),
            recall: recall::Recall::default(),
            files_at: files_at::FileList::default(),
            commands: command::Commands::default(),
            picks: BTreeSet::new(),
            unticked: BTreeSet::new(),
            answering: None,
            fields: None,
            connecting: connection::Connecting::default(),
            is_stopping: false,
            background: Background::default(),
            follow: follow::Follow::default(),
            plan: todo::Plan::default(),
            context: context::State::default(),
            saves: saved::Saves::default(),
            side: side::Side::default(),
            goals: goal::Goals::default(),
            speech: Speech::default(),
            sizes: space::Drawn::default(),
            rows: space::MOST_ROWS,
        }
    }

    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn status(&self) -> Status {
        let is_busy = self.context.is_compressing() || self.goals.is_checking();
        let busy = if is_busy { Status::Working } else { Status::Idle };
        self.turn_status().max(self.background.status()).max(busy)
    }

    fn turn_status(&self) -> Status {
        match (&self.transcript.lost, self.transcript.phase) {
            _ if self.transcript.asks() => Status::Waiting,
            (Some(lost), _) if !lost.is_held => Status::Waiting,
            (Some(_), _) | (None, Phase::Idle) => Status::Idle,
            _ => Status::Working,
        }
    }

    /// The status, unless the chat isn't connected and so may miss a change.
    pub fn live_status(&self) -> Option<Status> {
        (self.subscription.is_some() && self.loading == Loading::Done).then(|| self.status())
    }

    /// Whether the messages that are drawn are the newest ones. Those that were read ahead can be old.
    pub fn shows_newest(&self, cx: &gpui::App) -> bool {
        self.live_status().is_some()
            && !self.transcript.is_stale
            && self.formatting.is_none()
            && !self.follow.is_open()
            && !self.scroller.read(cx).is_scrolled_up()
    }

    /// A new chat that nobody has written in.
    pub fn is_blank(&self, cx: &gpui::App) -> bool {
        self.key.is_new()
            && self.transcript.entries().is_empty()
            && self.attachments.is_empty()
            && !self.is_listening()
            && !self.has_words()
            && self.composer.read(cx).value().is_empty()
    }

    /// Chooses the project of a chat that isn't made yet.
    pub fn set_home(&mut self, home: Option<Home>, cx: &mut Context<Self>) {
        if self.key.is_new() && !self.is_preparing {
            self.home = home;
            cx.notify();
        }
    }

    pub fn set_title(&mut self, title: SharedString, cx: &mut Context<Self>) {
        if self.title != title {
            self.title = title;
            cx.notify();
        }
    }

    /// The agent that this is the one chat of.
    pub fn agent(&self) -> Option<AgentKey> {
        let (machine, profile) = (self.key.machine.clone(), self.key.profile.clone());
        self.is_permanent.then_some(AgentKey { machine, profile })
    }

    pub fn is_permanent(&self) -> bool {
        self.is_permanent
    }

    /// It is the one chat of an agent, which is called `name`. `talk` is what Hermes says of that chat now. If that has
    /// another id than here, Hermes compressed it, or somebody else made it.
    pub fn set_permanent(&mut self, name: SharedString, talk: &Talk, cx: &mut Context<Self>) {
        let is_unsure = *talk == Talk::Unknown;
        if !self.is_permanent || self.is_unsure != is_unsure {
            (self.is_permanent, self.is_unsure) = (true, is_unsure);
            cx.notify();
        }
        self.set_title(name, cx);
        let Talk::Chat(chat) = talk else { return };
        // Hermes is making it, or a message is on its way to the one that is here.
        if self.key.id == chat.id || self.is_preparing || self.sending > 0 {
            return;
        }
        let is_here = !self.key.is_new() && [&chat.id, &chat.owner].contains(&&self.session_id);
        let old = self.key.clone();
        self.key.id = chat.id.clone();
        self.files.update(cx, |files, _| files.set_owner(self.key.clone()));
        Resends::moved(&old, &self.key, cx);
        if !is_here {
            self.session_id = chat.id.clone();
            self.files.update(cx, |files, _| files.set_chat(&self.session_id));
            self.subscription = None;
            self.heard = None;
            self.open(cx);
        }
        cx.emit(ChatEvent::Changed);
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_bar() {
            return self.focus_bar(window, cx);
        }
        match &self.fields {
            Some(fields) => fields.update(cx, |fields, cx| fields.focus(window, cx)),
            None => self.composer.update(cx, |composer, cx| composer.focus(window, cx)),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.gateway.is_some()
    }

    /// Hermes is archiving the chat, so nothing can be sent to it, and it keeps its id.
    pub fn hold(&mut self, is_held: bool, cx: &mut Context<Self>) {
        self.is_preparing = is_held;
        cx.notify();
    }

    /// Whether files are being read that go with the next message.
    pub fn is_attaching(&self) -> bool {
        self.attaching > 0
    }

    /// Whether what the user wrote is on its way, and would be lost with the app.
    pub fn is_sending(&self) -> bool {
        self.sending > 0 || self.follow.is_sending() || self.is_starting_goal()
    }

    /// Whether a goal or a loop is being made, which can still lack its limit.
    pub fn is_starting_goal(&self) -> bool {
        self.goals.is_starting
    }

    /// Whether there is something to come back to after the user leaves the chat.
    pub fn can_be_kept(&self) -> bool {
        !self.key.is_new() && !matches!(self.loading, Loading::Failed(_))
    }

    /// Takes text that wasn't sent the last time.
    pub fn set_draft(&mut self, draft: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.set_value(draft, window, cx));
    }

    pub fn connected(&mut self, gateway: Arc<Gateway>, session: Session, cx: &mut Context<Self>) {
        self.resume_access(&gateway, cx);
        if !self.goes_on {
            // It can be another Hermes now, which can do other things.
            self.files_at.reset();
            self.commands.reset();
            self.side.reset();
        }
        self.gateway = Some(gateway);
        self.session = Some(session.clone());
        self.files.update(cx, |files, cx| files.connected(session, cx));
        self.problem = None;
        self.saves.reconnected();
        self.tasks.outdate();
        self.has_asked_names = false;
        self.load_history(cx);
        self.ask_offer(cx);
        self.open(cx);
    }

    /// Whether an elapsed time is shown.
    fn is_timed(&self) -> bool {
        self.transcript.phase != Phase::Idle
            || self.background.is_timed()
            || self.follow.is_timed()
            || self.context.is_compressing()
            || self.side.is_waiting()
    }

    /// Keeps the elapsed times right while Hermes works.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking.is_some() || !self.is_timed() {
            return;
        }
        self.ticking = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let is_working = this.update(cx, |this, cx| {
                    let is_working = this.is_timed() && this.is_connected();
                    if is_working {
                        cx.notify();
                    } else {
                        this.ticking = None;
                    }
                    is_working
                });
                if !matches!(is_working, Ok(true)) {
                    return;
                }
            }
        }));
    }

    pub fn disconnected(&mut self, problem: Option<SharedString>, cx: &mut Context<Self>) {
        self.pause_access(cx);
        self.gateway = None;
        self.subscription = None;
        if !self.goes_on {
            self.background.clear();
        }
        self.context.stop_asking();
        self.goals.disconnected();
        self.problem = problem;
        // The next connection reads the chat again.
        self.loading = Loading::Busy;
        self.reading = Task::ready(());
        self.is_reading = false;
        cx.notify();
    }

    /// Draws the messages again too, which are a view of their own.
    fn redraw(&self, cx: &mut Context<Self>) {
        self.messages.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// The user closed the chat, but may come back to it.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.end_access(device::NOT_OPEN, cx);
        self.stop_listening("Stopped with its tab", cx);
        self.stop_reading(cx);
        self.files.update(cx, |files, cx| files.set_closed(true, cx));
    }

    /// The closed chat gets a tab again.
    pub fn reopen(&mut self, cx: &mut Context<Self>) {
        self.files.update(cx, |files, cx| files.set_closed(false, cx));
    }

    /// Stops the chat's events, and returns the text that wasn't sent.
    pub fn leave(&mut self, cx: &mut Context<Self>) -> (ChatKey, Unsent) {
        self.end_access(device::NOT_OPEN, cx);
        self.stop_reading(cx);
        self.files.update(cx, |files, cx| files.stop_sound(cx));
        self.folds.leave(&self.key, &mut self.transcript, cx);
        self.gateway = None;
        self.subscription = None;
        // What is still being read isn't for this chat any more, and would follow it again.
        self.reading = Task::ready(());
        self.background.clear();
        self.context.stop_asking();
        self.goals.clear();
        self.keep_edit(cx);
        let draft = self.take_draft(cx);
        (self.looking, self.taken_back) = (None, None);
        (self.key.clone(), draft)
    }

    /// The parameters that name this chat, and `more`.
    fn params(&self, mut more: Value) -> Value {
        more["session_id"] = (*self.session_id).into();
        more["profile"] = (*self.key.profile).into();
        more
    }

    /// Takes the events of the connection that the chats share. What Hermes wants from this computer comes
    /// to `serve` instead, for one chat only.
    pub fn receive(&mut self, events: &[Event], cx: &mut Context<Self>) {
        if self.gateway.is_none() {
            // Most closed chats aren't connected again until the user opens them, and all is read then.
            return;
        }
        if self.loading == Loading::Busy {
            self.early.extend(events.iter().filter(|event| !event.session_id.is_empty()).cloned());
            return;
        }
        self.follow_routines(events, cx);
        let mut changes = Vec::new();
        let mut is_ours = false;
        let mut has_work_changed = false;
        let before = (self.turn_status(), self.transcript.commands());
        let phase = self.transcript.phase;
        let was_idle = phase == Phase::Idle;
        let was_stopping = self.is_stopping;
        let mut has_failed = false;
        let mut has_ended = false;
        let provider = self.model.current.as_ref().map(|it| it.provider.clone());
        let id = self.session_id.clone();
        for event in events.iter().filter(|event| event.session_id == id) {
            if event.kind == transcript::GAP {
                // The gateway gave up on us, so events are missing.
                return self.open(cx);
            }
            self.remember(event);
            if self.hear_side(event, cx) || self.hear_warning(event, cx) {
                continue;
            }
            has_work_changed |= self.follow_work(event, cx) | self.follow_todos(event);
            if work::is_ours(event) || crate::todo::is_ours(event) {
                // There can be many of them, and they change nothing else.
                continue;
            }
            // What this app does itself comes here too, but it takes the message away on its own.
            if event.kind == "session.updated"
                && event.payload["operation"] == "rewind"
                && !self.is_preparing
                && let Some(row) = event.payload["target_message"]["id"].as_i64()
            {
                // They name places that may be gone after this.
                self.changed(std::mem::take(&mut changes), cx);
                self.was_forgotten(row, cx);
                if self.transcript.forget(row) {
                    self.shown = None;
                    let count = self.transcript.entries().len();
                    self.scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
                }
            }
            is_ours = true;
            has_ended |= event.kind == "message.complete";
            has_failed |= event.kind == "error" || event.payload["status"] == "error";
            changes.extend(self.transcript.apply(event));
            if event.kind == "message.start"
                && let Some(Item::Task(notice)) = self.transcript.entries().last().map(|entry| &entry.item)
            {
                self.tasks.heard(notice);
            }
            self.model.follow(event);
            self.follow_context(event);
            self.follow_goals(event, cx);
        }
        self.end_todos();
        if is_ours {
            self.changed(changes, cx);
            self.read_question(cx);
        }
        if has_work_changed {
            self.tick(cx);
            cx.notify();
        }
        if self.turn_changed(phase) {
            self.read_work(cx);
        }
        let is_idle = self.transcript.phase == Phase::Idle;
        if has_ended || !was_idle && is_idle {
            self.ask_standing(true, cx);
        }
        if !was_idle && is_idle {
            self.ask_limits(Why::Turn, cx);
        } else if self.model.current.as_ref().map(|it| &it.provider) != provider.as_ref() {
            self.ask_limits(Why::Chosen, cx);
        }
        let after = (self.turn_status(), self.transcript.commands());
        if let Some(event) = asks(&before, &after) {
            cx.emit(event);
        }
        match (before.0, after.0) {
            (Status::Working | Status::Waiting, Status::Idle) if has_failed => cx.emit(ChatEvent::Failed),
            // The user knows about a stop, and a message that waits starts the next turn at once.
            (Status::Working | Status::Waiting, Status::Idle)
                if !was_idle
                    && !was_stopping
                    && !self.transcript.has_next()
                    // The goal tells once it is over, and not after each of its turns.
                    && !self.goals.goes_on()
                    && self.transcript.lost.is_none() =>
            {
                cx.emit(ChatEvent::Finished);
            }
            _ => {}
        }
    }

    /// Remembers how far the events were seen, so that those after it can be asked for.
    fn remember(&mut self, event: &Event) {
        if let Some((_, last)) = &mut self.heard {
            *last = event.seq.max(*last);
        }
        self.doubt.heard(event);
    }

    fn changed(&mut self, changes: Vec<Change>, cx: &mut Context<Self>) {
        if !changes.is_empty() {
            self.shown = None;
        }
        let (edits, mut updated) = edits(changes);
        let count = self.transcript.entries().len();
        let added = edits.iter().map(|edit| if let Edit::Append(new) = edit { *new } else { 0 }).sum();
        let moved = edits.iter().map(|edit| match edit {
            Edit::Append(new) => count.saturating_sub(*new),
            Edit::Insert(index) | Edit::Remove(index) => *index,
        });
        let moved = moved.chain(updated.iter().copied()).collect::<BTreeSet<_>>();
        self.scroller.update(cx, |scroller, cx| {
            for edit in edits {
                match edit {
                    Edit::Append(count) => scroller.append(count, cx),
                    Edit::Insert(index) => scroller.splice(index..index, 1, cx),
                    Edit::Remove(index) => scroller.splice(index..index + 1, 0, cx),
                };
            }
        });
        let open_reply = self.transcript.open_reply();
        if let Some(key) = self.open_reply.filter(|key| Some(*key) != open_reply) {
            // A path at its end is complete now.
            updated.extend(self.transcript.entries().iter().rposition(|entry| entry.key == key));
        }
        self.open_reply = open_reply;
        for index in &updated {
            let entry = &self.transcript.entries()[*index];
            // Hermes can join another message with it.
            self.questions.remove(&entry.key);
            if let Item::Assistant(text) = &entry.item
                && let Some(reply) = self.replies.get_mut(&entry.key)
            {
                reply.update(text, open_reply == Some(entry.key), cx);
            }
        }
        let below = updated.iter().filter_map(|index| self.below(*index, cx)).collect::<Vec<_>>();
        updated.extend(below);
        self.scroller.update(cx, |scroller, cx| {
            for index in updated {
                scroller.remeasure_items(index..index + 1, cx);
            }
        });
        moved.into_iter().for_each(|index| self.remeasure_box_above(index, cx));
        self.open_needed_box(cx);
        // The next turn can have started already, which then is the last one.
        for index in count.saturating_sub(added)..count {
            if self.transcript.entries()[index].item.is_failure() {
                self.open_box(index, cx);
            }
        }
        if self.transcript.phase != Phase::Working {
            self.is_stopping = false;
        }
        let first = self.transcript.prompts.first().map(|prompt| &prompt.id);
        if self.answering.as_ref().is_some_and(|id| first != Some(id)) {
            self.answering = None;
            self.picks.clear();
        }
        if self.secret().is_none() {
            // What was typed must not stay in memory.
            self.fields = None;
        }
        self.follow_connecting();
        self.change_arrived(cx);
        self.repair(cx);
        self.tick(cx);
        self.search_again(cx);
        // The buttons of the last message and the head of a closed box depend on what Hermes does.
        let phase = self.phase();
        if std::mem::replace(&mut self.last_phase, phase) != phase {
            self.redraw(cx);
        }
        cx.notify();
    }

    /// What the messages show of what Hermes does.
    fn phase(&self) -> (Phase, bool, bool) {
        (self.transcript.phase, self.transcript.lost.is_some(), self.transcript.works_on_last())
    }

    fn is_live(&self) -> bool {
        self.gateway.is_some() && self.loading == Loading::Done
    }

    /// Whether files go with the next message.
    fn has_files(&self) -> bool {
        !self.attachments.is_empty() || !self.kept.is_empty()
    }

    /// Whether a message can go out.
    fn is_ready(&self) -> bool {
        self.is_at_rest() && !self.is_closed()
    }

    /// Whether the chat does nothing of its own right now.
    fn is_at_rest(&self) -> bool {
        self.is_live() && !self.is_preparing && self.attaching == 0 && !self.context.is_compressing()
    }

    /// Sends the composer's text, as an answer if Hermes waits for one.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_by_enter(false, window, cx) {
            return;
        }
        self.drop_returned(window, cx);
        let text = self.composer.read(cx).value().trim().to_owned();
        let question = self.answered_question().cloned();
        let has_more = if question.is_some() { !self.picks.is_empty() } else { self.has_files() };
        let can_send = self.is_ready() || question.is_some() && self.is_at_rest();
        if !can_send || self.is_box_unsure() || (text.is_empty() && !has_more) {
            return;
        }
        if question.is_some() && (self.answering.is_some() || !self.has_read_question(window, cx)) {
            return;
        }
        self.stop_waiting_for_history();
        self.files_at.close();
        self.commands.close();
        if self.is_changing_queued() {
            return self.save_queued(text, window, cx);
        }
        if question.is_none()
            && self.is_changing_last()
            && let Some(why) = commands::why_no_message(&text)
        {
            return self.note(&text, why, cx);
        }
        let is_message = question.is_none() && self.editing.is_none();
        let command = match is_message.then(|| self.take_command(&text, window, cx)) {
            Some(Fate::Done) => return,
            Some(Fate::Prompt(command)) => Some(command),
            Some(Fate::Message) | None => None,
        };
        self.context.error = None;
        // The user wants to see it among the messages.
        self.close_subagent(cx);
        self.speech.error = None;
        cx.emit(ChatEvent::Sent);
        if let Some(prompt) = question {
            self.answer_box.send(&prompt.id, &text);
            self.answer_question(&prompt, text, cx);
        } else if self.editing.is_some() {
            return self.finish_edit(text, window, cx);
        } else if let Some(command) = command {
            self.send_message(command, Source::Command, window, cx);
        } else {
            self.send(text, window, cx);
        }
        self.composer.update(cx, |composer, cx| composer.set_value("", window, cx));
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let (Some(gateway), Some(generation)) = (self.gateway.clone(), self.transcript.generation) else {
            return;
        };
        self.is_stopping = true;
        cx.notify();
        let mut params = self.params(json!({"execution_generation": generation}));
        if self.goals.goes_on() {
            // With this, Hermes takes it for the stop of a person, and pauses the goal too. The queue goes on.
            params["hold_queue"] = false.into();
        }
        cx.spawn(async move |this, cx| {
            if gateway.call("session.interrupt", params).await.is_err() {
                // The turn may have ended meanwhile, so look at what is true now.
                this.update(cx, |this, cx| this.open(cx)).ok();
            }
        })
        .detach();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let paths = attachment::pick(cx);
        cx.spawn(async move |this, cx| {
            let paths = paths.await;
            this.update(cx, |this, cx| match paths {
                Ok(Some(paths)) => this.attach(from_paths(paths), cx),
                Ok(None) => {}
                Err(error) => {
                    this.attach_error = Some(error);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Takes images and files from the clipboard. If there are none, the composer pastes the text.
    fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let read = attachment::from_clipboard(item);
        let has_files = read.is_some();
        read.into_iter().for_each(|read| self.attach(read, cx));
        has_files
    }

    fn attach(&mut self, read: Read, cx: &mut Context<Self>) {
        let is_changing = self.is_changing_queued();
        if self.is_closed() {
            return;
        }
        if self.answer_box.is_open() || is_changing {
            let why = if is_changing { waiting::NO_FILES } else { answer::NO_FILES };
            self.attach_error = Some(why.into());
            return cx.notify();
        }
        self.attaching += 1;
        self.attach_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let results = cx.background_spawn(async move { read() }).await;
            this.update(cx, |this, cx| {
                this.attaching -= 1;
                for result in results {
                    match result {
                        Ok(attachment) => this.draft_files().push(attachment),
                        Err(error) => this.attach_error = Some(format!("{error:#}").into()),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn retry(&self, cx: &mut Context<Self>) -> Button {
        Button::new("retry")
            .small()
            .outline()
            .label("Try again")
            .on_click(cx.listener(|this, _, _, cx| this.open(cx)))
    }

    /// Why messages that are shown may be out of date.
    fn failure(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let Loading::Failed(error) = &self.loading else { return None };
        let has_entries = !self.transcript.entries().is_empty();
        has_entries.then(|| failure(error.clone(), self.retry(cx), theme))
    }

    /// Why the messages don't start with the first one.
    fn older_failure(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let error = format!("The older messages are missing. {}", self.older_error.as_ref()?);
        let retry = Button::new("retry-older").small().outline().label("Try again");
        let retry = retry.on_click(cx.listener(|this, _, _, cx| {
            this.set_older_error(None, cx);
            this.load_older(cx);
        }));
        Some(failure(error.into(), retry, theme).mt_2().mb_3())
    }

    /// What Hermes does now, and for how long.
    fn activity(&self, theme: Theme, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let is_offline = self.gateway.is_none();
        let activity = if is_offline {
            Some(match &self.problem {
                Some(problem) => format!("{problem} · Reconnecting…"),
                None => "Connecting…".into(),
            })
        } else if self.is_stopping {
            Some("Stopping".into())
        } else if self.context.is_compressing() {
            Some("Compressing the chat".into())
        } else {
            let turn = self.transcript.activity(Preferences::of(cx).shows_steps);
            let turn = turn.or_else(|| self.goals.is_checking().then(|| "Checking the goal".into()));
            turn.or_else(|| self.hides_side().then(String::new))
        }?;
        let is_timed = !is_offline && self.transcript.lost.is_none();
        let is_timed = is_timed && (self.context.is_compressing() || self.transcript.phase != Phase::Idle);
        let since = self.context.since().or(self.transcript.started_at);
        let elapsed = since.filter(|_| is_timed).map(|start| elapsed(now() - start));
        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .flex_none()
            .h(rems(1.75))
            .text_xs()
            .text_color(theme.muted)
            .child(icon_slot().children(match self.turn_status() {
                _ if is_offline => Some(loader(12., theme.warning).into_any_element()),
                // Hermes does nothing until the user answers.
                Status::Waiting => {
                    Some(Icon::new(IconName::Bell).xsmall().text_color(theme.warning).into_any_element())
                }
                _ if self.context.is_compressing() => Some(loader(12., theme.accent).into_any_element()),
                _ if self.goals.is_checking() => Some(loader(12., theme.accent).into_any_element()),
                Status::Working => Some(loader(12., theme.accent).into_any_element()),
                Status::Idle | Status::Running => None,
            }))
            .child(div().min_w_0().truncate().child(activity))
            .children(elapsed.map(|elapsed| div().flex_none().child(elapsed)))
            .children(self.side_button(window, cx));
        Some(row.into_any_element())
    }

    /// Whether the message box has a place for files.
    fn shows_files(&self) -> bool {
        self.has_files() || self.attaching > 0
    }

    /// The files that go with the next message. They scroll if they need more than `most`.
    fn attachments(
        &self,
        most: Pixels,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.shows_files() {
            return None;
        }
        let kept = self.kept.iter().enumerate().map(|(index, file)| {
            let name = refs::name(&file.path).to_owned();
            let path = file.path.clone();
            chip(Icon::new(IconName::File).small().text_color(theme.muted), name.into(), None, theme).child(
                remove(("forget", index)).on_click(cx.listener(move |this, _, _, cx| {
                    this.kept.retain(|it| it.path != path);
                    cx.notify();
                })),
            )
        });
        let kept = kept.collect::<Vec<_>>();
        let chips = self.attachments.iter().enumerate().map(|(index, attachment)| {
            let key = attachment.key.clone();
            let picture = match &attachment.picture {
                Some(picture) => img(picture.image.clone())
                    .size(rems(2.))
                    .flex_none()
                    .rounded_sm()
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element(),
                None => Icon::new(IconName::File).small().text_color(theme.muted).into_any_element(),
            };
            let size = readable_size(attachment.bytes.len());
            chip(picture, attachment.name.clone().into(), Some(size.into()), theme).child(
                remove(("detach", index)).on_click(cx.listener(move |this, _, _, cx| {
                    this.attachments.retain(|it| it.key != key);
                    cx.notify();
                })),
            )
        });
        let spinner = (self.attaching > 0).then(|| loader(12., theme.muted));
        let files = div().flex().flex_wrap().items_center().gap_2();
        let files = files.children(kept).children(chips).children(spinner);
        let files = div()
            .on_children_prepainted(self.follow_height(cx, |drawn, height| drawn.all_files = height))
            .child(files);
        let files = scroll_box("files".into(), div().child(files), -0.5, window, cx).max_h(most);
        let files = div()
            .on_children_prepainted(self.follow_height(cx, |drawn, height| drawn.files = height))
            .child(files);
        Some(files)
    }

    /// What else is in the message box, above the text.
    fn extras(
        &self,
        share: Share,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let parts = [
            self.sign_in_line(theme, cx),
            self.work_line(share.work, theme, window, cx),
            self.corrections_line(theme, cx),
            self.kept_line(theme, cx),
            self.answer_line(theme),
            self.editing_line(theme, cx),
            self.reply_line(theme, cx),
            self.attachments(share.files, theme, window, cx),
        ];
        parts.iter().any(Option::is_some).then(|| {
            let extras = div().flex().flex_col().gap_2().children(parts.into_iter().flatten());
            div()
                .on_children_prepainted(self.follow_height(cx, |drawn, height| drawn.extras = height))
                .child(extras)
                .into_any_element()
        })
    }

    /// In a tight tile it `is_tight`, and has no `extras`. They are above it then, with its other buttons.
    fn composer(
        &self,
        extras: Option<AnyElement>,
        is_tight: bool,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // What is saved is what the user sees.
        let is_saving = self.is_preparing && self.is_changing_queued();
        let this = cx.weak_entity();
        let paste = move |item: &ClipboardItem, _: &mut Window, cx: &mut gpui::App| {
            this.update(cx, |this, cx| this.paste(item, cx)).unwrap_or(false)
        };
        let composer = div().flex().flex_col().rounded_md().border_1().map(|composer| match () {
            // It belongs to the card. That the chat can use the computer is said by its line in any case.
            _ if self.answer_box.is_open() => {
                composer.border_color(theme.highlight.opacity(0.5)).bg(theme.highlight.opacity(0.08))
            }
            _ if self.has_computer() => composer.border_color(theme.warning.opacity(0.5)).bg(theme.panel),
            _ => composer.border_color(theme.border).bg(theme.panel),
        });
        let composer = if is_tight { composer.gap_1().p_1() } else { composer.gap_2().p_2() };
        let text = message_box(&self.composer, self.placeholders(), paste, is_saving, theme);
        let text = div()
            .on_children_prepainted(self.follow_height(cx, |drawn, height| drawn.text = height))
            .child(self.with_recall(text, cx));
        // The list comes first, so that Escape closes only it.
        let composer = self
            .with_lists(composer, theme, window, cx)
            .capture_action(cx.listener(|this, _: &Escape, window, cx| this.step_back(window, cx)))
            .children(self.access_line(theme, cx))
            .children(self.voice_lines(theme, cx))
            .children(extras);
        // The microphone is always beside the button that sends, also where the others have no space.
        let send = div().flex_none().flex().items_center().gap_1();
        let send = send.children(self.dictate_button(theme, cx)).child(self.send_button(cx));
        if is_tight {
            let row = div().flex().items_end().gap_1();
            // The button is at the height of the last line.
            return composer.child(
                row.child(text.flex_1().min_w_0().overflow_hidden())
                    .child(div().flex_none().py(px(6.)).pr_1().child(send)),
            );
        }
        let buttons = div().flex().items_center().gap_1();
        composer.child(text).child(buttons.child(self.tools(theme, window, cx)).child(send))
    }

    /// The buttons below the text that the user writes, without the microphone and the one that sends it.
    fn tools(&self, theme: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let is_question = self.answer_box.is_open();
        let is_changing = self.is_changing_queued();
        // Where it is too narrow, a button that doesn't fit goes on a second line, which isn't seen, and so do all after
        // it. So none covers the button that sends. The space around the buttons is for their focus rings.
        div()
            .flex_1()
            .min_w_0()
            .h(BUTTON.to_pixels(window.rem_size()) + px(6.))
            .overflow_hidden()
            .m(px(-3.))
            // The gap after the empty part below.
            .ml(px(-3.) - GAP.to_pixels(window.rem_size()))
            .p(px(3.))
            .flex()
            .flex_wrap()
            .content_start()
            .items_center()
            .gap(GAP)
            // With this before it, the first button can go there too.
            .child(div().w_0().h(BUTTON))
            .child(
                Button::new("attach")
                    .ghost()
                    .small()
                    .flex_none()
                    .icon(paperclip_icon())
                    .tooltip(match () {
                        _ if is_question => answer::NO_FILES,
                        _ if is_changing => waiting::NO_FILES,
                        _ => "Attach files",
                    })
                    .disabled(is_question || is_changing)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))),
            )
            .children(self.access_button(cx))
            .child(
                div()
                    .on_children_prepainted(self.follow_model(cx))
                    .flex_1()
                    // As wide as the sign for the model.
                    .min_w(MODEL_SIGN)
                    .child(div().flex().child(self.model_button(theme, window, cx))),
            )
    }

    /// It stops Hermes while it works and there is nothing to send.
    fn send_button(&self, cx: &mut Context<Self>) -> Button {
        let is_question = self.answer_box.is_open();
        let is_changing = self.is_changing_queued();
        let has_more = if is_question { !self.picks.is_empty() } else { self.has_files() };
        let is_empty = self.composer.read(cx).value().trim().is_empty() && !has_more;
        let missing = self.speech.dictation.blocks_sending(false);
        // What the user wrote can still be sent while Hermes works.
        let can_stop =
            is_empty && !is_changing && self.gateway.is_some() && self.transcript.phase == Phase::Working;
        match can_stop {
            true => Button::new("stop")
                .primary()
                .small()
                .flex_none()
                .icon(stop_icon())
                .tooltip("Stop")
                .disabled(self.is_stopping)
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            false => Button::new("send")
                .primary()
                .small()
                .flex_none()
                .icon(if is_changing { IconName::Check } else { IconName::ArrowUp })
                .tooltip(match () {
                    _ if let Some(why) = missing => why,
                    _ if is_question => "Send your answer (Enter)",
                    _ if self.context.is_compressing() => "You can send again once the chat is compressed",
                    _ if is_changing => "Save the waiting message (Enter)",
                    _ => "Send (Enter)",
                })
                .disabled(
                    is_empty
                        || missing.is_some()
                        || !(self.is_ready() || is_question && self.is_at_rest())
                        || is_changing && !self.can_save_queued(),
                )
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
        }
    }
}

impl EventEmitter<ChatEvent> for ChatView {}

/// The messages of a chat. They are a cached view of their own, so that they are drawn again only when they
/// change, and not for every key press or animation around them.
struct Messages {
    chat: WeakEntity<ChatView>,
}

impl Render for Messages {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let Some(chat) = self.chat.upgrade() else { return div() };
        let scroller = chat.read(cx).scroller.clone();
        let scroller = MessageScroller::new("messages", scroller, move |index, window, cx| {
            chat.update(cx, |chat, cx| {
                // Only above the start of the chat. A space that a page takes away again would move what is read.
                let is_start = index == 0 && chat.older.is_none();
                div().when(is_start, |it| it.pt_2()).child(chat.entry(index, theme, window, cx))
            })
        })
        .with_list_style(StyleRefinement::default().pt_0())
        .with_row_style(StyleRefinement::default().px_5().pb_0())
        .with_bottom_fade(theme.background);
        div().size_full().child(scroller)
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        self.update_fields(window, cx);
        self.update_connecting(window, cx);
        self.update_answer_box(window, cx);
        self.restore_edit(window, cx);
        self.follow_queued_edit();
        self.insert_dictated(window, cx);
        self.follow_bar(window, cx);
        self.asked = self.transcript.prompts.first().map(|prompt| Look::of(card_id(prompt), window, cx));
        self.follow_card(window, cx);
        self.follow_saved(window, cx);
        self.find_fill(cx);
        self.find_side(cx);
        let side = self.side_card(theme, window, cx);
        let view = self.take_view();
        let has_entries = !self.transcript.entries().is_empty();
        let is_formatting = self.is_formatting(cx);
        let center = || div().flex_1().min_h_0().flex().flex_col().items_center().justify_center().gap_3();
        let body = match &self.loading {
            Loading::Failed(error) if !has_entries => center()
                .px_5()
                .text_center()
                .child(div().text_color(theme.error).child(error.clone()))
                .child(self.retry(cx))
                .into_any_element(),
            _ if is_formatting || self.loading == Loading::Busy && !has_entries => {
                center().child(loader(16., theme.muted)).into_any_element()
            }
            _ if !has_entries => {
                let hint = match self.key.is_new() {
                    true if self.is_unsure => "Hermes doesn't say whether there are messages.",
                    true if !self.is_permanent => "Write the first message",
                    _ => "No messages yet",
                };
                let home = self.home.as_ref().filter(|_| self.key.is_new()).map(|home| {
                    let line = || div().max_w_full().truncate();
                    let folder = home.folder.clone().map(|folder| line().text_xs().child(folder));
                    let name = line().text_color(theme.text).child(format!("New chat in {}", home.name));
                    let home = div().max_w_full().px_5().flex().flex_col().items_center().gap_1();
                    home.child(name).children(folder)
                });
                center().text_color(theme.muted).children(home).child(hint).into_any_element()
            }
            _ => {
                let messages = self.messages.clone().cached(StyleRefinement::default().size_full());
                div().flex_1().min_h_0().child(messages).into_any_element()
            }
        };
        let body =
            if has_entries || self.is_live() { self.followed(theme, cx) } else { None }.unwrap_or(body);
        let problems = [
            &self.queue_error,
            &self.attach_error,
            &self.model.error,
            &self.rewrite_error,
            &self.access_error,
            &self.context.error,
            &self.goals.error().cloned(),
            &self.speech.dictation.error,
            &self.speech.error,
        ];
        let problems = problems.into_iter().flatten().cloned();
        let problems = problems.map(|text| div().px_2().text_xs().text_color(theme.error).child(text));
        let has_bar = self.has_bar();
        let takes_files = !self.answer_box.is_open() && !self.is_changing_queued() && !self.is_closed();
        let cards = [
            self.failure(theme, cx).map(IntoElement::into_any_element),
            self.prompt(theme, window, cx),
            self.lost_card(theme, window, cx),
            self.unsent(theme, window, cx),
            self.model_question(theme, window, cx),
        ];
        let has_cards = cards.iter().any(Option::is_some);
        self.files_at.follow_cards(has_cards, Instant::now());
        if has_cards && self.commands.close() {
            self.files_at.covered_commands(Instant::now());
        }
        let has_cards = has_cards || side.is_some();
        let queue = self.queue(theme, window, cx);
        let question = self.transcript.prompts.first().map(card_id);
        let wants = Wants {
            has_cards,
            question: question.map_or(Pixels::ZERO, |id| least_height(&id, window, cx)),
            has_access: self.has_computer(),
            voice_lines: usize::from(self.has_words() || self.is_listening())
                + usize::from(self.is_reading_aloud()),
            work: self.background.list_height().to_pixels(window.rem_size()),
        };
        let share = self.sizes.share(wants, window.rem_size());
        if self.rows != share.rows {
            self.rows = share.rows;
            self.composer.update(cx, |composer, cx| composer.set_auto_grow(1, share.rows, cx));
        }
        let queue_height = self.queue_height(window, cx);
        let has_line =
            !has_bar && !share.is_tight && self.sizes.has_limits(wants, queue_height, window.rem_size());
        let limits = (!share.is_tight).then(|| self.limits_line(has_line, theme, window, cx));
        let goals = self.goal_lines(theme, window, cx);
        let bar = has_bar.then(|| self.bar(theme, cx));
        let below = [
            self.activity(theme, window, cx),
            self.command_line(theme).map(IntoElement::into_any_element),
            self.todo_line(wants, queue_height, theme, window, cx),
            queue,
        ];
        let extras = if has_bar { None } else { self.extras(share, theme, window, cx) };
        let has_extras = extras.is_some();
        let (above, extras) = match share.is_tight {
            _ if has_bar => (Vec::new(), None),
            true => {
                // As wide as in the message box, so that it is as high there.
                let place = |it: AnyElement| div().px(rems(0.5)).mx(px(1.)).child(it).into_any_element();
                let tools = place(self.tools(theme, window, cx).into_any_element());
                (vec![extras.map(place), Some(tools)], None)
            }
            false => (Vec::new(), extras),
        };
        let shown = view.map(|view| view.index(cards.iter().flatten().count()));
        let cards = cards.into_iter().chain([side]).chain(below).chain(above).flatten().collect();
        let cards = card_area(cards, shown, window, cx);
        div()
            .on_children_prepainted(self.follow_tile(has_line, window.rem_size(), cx))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .drag_over::<ExternalPaths>(move |style, _, _, _| match takes_files {
                true => style.bg(theme.accent.opacity(0.12)),
                false => style,
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if !this.is_closed() {
                    this.attach(from_paths(paths.paths().to_vec()), cx);
                }
                this.focus(window, cx);
            }))
            .children(self.finder_bar(theme, cx))
            .child(body)
            .child(
                // The cards and the queue give way in a low tile, so that the message box stays.
                div()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .px_5()
                    .when(share.is_tight, |it| it.pb_1())
                    .pt_1()
                    .child(
                        column().min_h_0().flex().flex_col().gap_2().children(cards).child(
                            div()
                                .on_children_prepainted(self.follow_below(has_extras, cx))
                                .flex_none()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .children(problems)
                                .children(self.warning_line(theme, cx))
                                .children(self.command_note(theme))
                                .children(goals)
                                .child(match bar {
                                    Some(bar) => bar,
                                    None => {
                                        let composer =
                                            self.composer(extras, share.is_tight, theme, window, cx);
                                        composer.into_any_element()
                                    }
                                }),
                        ),
                    )
                    .children(limits.map(|limits| column().flex_none().child(limits))),
            )
    }
}

/// Hands the files of a message to Hermes, and completes the message with what they are called there.
struct Upload<'a> {
    gateway: &'a Gateway,
    session: &'a Session,
    message: &'a mut Value,
    /// Hermes reads only what comes after the name of a command as its words.
    is_command: bool,
}

impl Upload<'_> {
    async fn run(
        self,
        kept: &[Kept],
        attachments: &[Attachment],
        text: &str,
        cx: &gpui::AsyncApp,
    ) -> Result<()> {
        let mut references = Vec::new();
        let mut images = Vec::new();
        for file in kept {
            references.push(file.reference());
        }
        for file in attachments.iter().cloned() {
            if file.image_type.is_some() {
                let session = self.session.clone();
                let profile = ProfileId::new(self.message["profile"].as_str().unwrap_or_default());
                let upload = cx.background_spawn(async move {
                    let data = file.data_url();
                    session.run_on_file(|client| client.upload_image(&profile, &file.name, &data))
                });
                let image = upload.await?;
                images.push(json!({"path": image.path, "mime": image.mime_type}));
            } else {
                let mut params = json!({"name": file.name});
                params["session_id"] = self.message["session_id"].clone();
                params["profile"] = self.message["profile"].clone();
                params["data_url"] = cx.background_spawn(async move { file.data_url() }).await.into();
                let answer = self.gateway.transfer("file.attach", params).await?;
                references.push(answer["ref_text"].as_str().unwrap_or_default().to_owned());
            }
        }
        let is_only_images = text.is_empty() && references.is_empty();
        let text = if is_only_images { IMAGE_QUESTION } else { text };
        self.message["text"] = match self.is_command && !references.is_empty() {
            true => format!("{text}\n\n{}", references.join("\n")),
            false => with_references(&references, text),
        }
        .into();
        if !images.is_empty() {
            self.message["attachments"] = images.into();
        }
        Ok(())
    }
}

/// A message with the names of its files before the user's words.
fn with_references(references: &[String], text: &str) -> String {
    if references.is_empty() {
        return text.to_owned();
    }
    format!("{}\n\n{text}", references.join("\n")).trim_end().to_owned()
}

/// What the user is told if Hermes asks something new. `before` and `after` are the status and the questions for this
/// computer. Such a question is told also while another one waits, which doesn't change the status.
fn asks(before: &(Status, Vec<RequestId>), after: &(Status, Vec<RequestId>)) -> Option<ChatEvent> {
    match after.1.iter().find(|id| !before.1.contains(id)) {
        Some(id) => Some(ChatEvent::AsksForComputer(id.clone())),
        None => (before.0 != Status::Waiting && after.0 == Status::Waiting).then_some(ChatEvent::Asks),
    }
}

/// What happens to the rows of the list.
#[derive(Debug, PartialEq)]
enum Edit {
    /// This many come at the end.
    Append(usize),
    Insert(usize),
    Remove(usize),
}

/// What a batch of changes does to the list, in this order, and which rows have another height after it.
fn edits(changes: Vec<Change>) -> (Vec<Edit>, BTreeSet<usize>) {
    let (mut edits, mut updated) = (Vec::new(), BTreeSet::new());
    for change in changes {
        match change {
            Change::Added => match edits.last_mut() {
                Some(Edit::Append(count)) => *count += 1,
                _ => edits.push(Edit::Append(1)),
            },
            Change::Removed(index) => {
                updated = updated
                    .iter()
                    .filter(|it| **it != index)
                    .map(|it| it - usize::from(*it > index))
                    .collect();
                edits.push(Edit::Remove(index));
            }
            Change::Inserted(index) => {
                updated = updated.iter().map(|it| it + usize::from(*it >= index)).collect();
                // Its space depends on what is above.
                updated.insert(index + 1);
                edits.push(Edit::Insert(index));
            }
            Change::Updated(index) => _ = updated.insert(index),
        }
    }
    (edits, updated)
}

#[cfg(test)]
mod tests {
    use super::{Attachment, Change, ChatEvent, Edit, Quote, Returned, Status, asks, edits};
    use crate::transcript::{Event, REQUEST, Transcript};
    use serde_json::json;

    /// Does with the keys of the entries what the list does with its rows.
    fn follow(rows: &mut Vec<u64>, chat: &Transcript, changes: Vec<Change>) {
        for edit in edits(changes).0 {
            // A new row shows the entry that is there in the end.
            match edit {
                Edit::Append(count) => rows.extend(std::iter::repeat_n(0, count)),
                Edit::Insert(index) => rows.insert(index, 0),
                Edit::Remove(index) => _ = rows.remove(index),
            }
        }
        assert_eq!(rows.len(), chat.entries().len());
    }

    /// Each question for this computer is told by itself, and any other only if nothing waited before.
    #[test]
    fn new_questions_are_told_once() {
        let mut chat = Transcript::default();
        let mut told = |kind: &str, id: &str, method: &str| {
            let state = |chat: &Transcript| {
                let status = if chat.prompts.is_empty() { Status::Working } else { Status::Waiting };
                (status, chat.commands())
            };
            let before = state(&chat);
            let payload = json!({"id": id, "method": method, "params": {"tool": "terminal", "detail": "ls"}});
            chat.apply(&Event { kind: kind.into(), payload, ..Event::default() });
            match asks(&before, &state(&chat)) {
                Some(ChatEvent::AsksForComputer(id)) => id.to_string(),
                Some(ChatEvent::Asks) => "something".into(),
                _ => String::new(),
            }
        };
        let (cancel, computer) = ("request.cancel", "device.authorize");
        assert_eq!(told(REQUEST, "a", computer), "a");
        assert_eq!(told(REQUEST, "a", computer), "", "it came twice");
        assert_eq!(told(REQUEST, "b", computer), "b", "the first one still waits");
        assert_eq!(told(REQUEST, "c", "sudo"), "");
        for id in ["b", "a", "c"] {
            assert_eq!(told(cancel, id, ""), "");
        }
        assert_eq!(told(REQUEST, "d", "sudo"), "something");
        assert_eq!(told(REQUEST, "e", "secret"), "");
        assert_eq!(told(REQUEST, "f", computer), "f", "a password is asked for already");
    }

    /// Hermes gives a pushed message back that this app took for read, and all of it comes at once.
    #[test]
    fn a_batch_leaves_as_many_rows_as_entries() {
        let event = |kind: &str, payload| Event { kind: kind.into(), payload, ..Event::default() };
        let start = |id: &str| Event { message: Some(id.into()), ..event("message.start", json!({})) };
        let pending = |is_pushed: bool| {
            let status = if is_pushed { "started" } else { "queued" };
            let two = json!({"admission_id": "id-two", "input_id": "two", "text": "two", "status": status,
                "steering": is_pushed});
            event("session.info", json!({"running": true, "pending": [two]}))
        };
        for is_batch in [false, true] {
            let (mut chat, mut rows) = (Transcript::default(), Vec::new());
            let changes = chat.send(&"one".into(), "one".into(), 1.);
            follow(&mut rows, &chat, changes);
            let tool = json!({"tool_id": "a", "name": "x"});
            let text = json!({"turn_id": "t", "segment": 1, "offset": 0, "text": "Done"});
            let first = [start("id-one"), event("tool.start", tool.clone()), pending(false), pending(true)];
            let then = [
                event("tool.complete", tool),
                event("message.delta", text),
                event("message.complete", json!({"text": "Done", "status": "complete"})),
                start("id-two"),
            ];
            first.iter().for_each(|event| {
                let changes = chat.apply(event);
                follow(&mut rows, &chat, changes);
            });
            let is_removed = |changes: &[Change]| changes.iter().any(|it| matches!(it, Change::Removed(_)));
            let mut all = Vec::new();
            for event in &then {
                let changes = chat.apply(event);
                if is_batch {
                    all.extend(changes);
                } else {
                    follow(&mut rows, &chat, changes);
                }
            }
            assert_eq!(is_removed(&all), is_batch);
            follow(&mut rows, &chat, all);
        }
    }

    #[test]
    fn a_message_that_the_user_changed_is_another_one() {
        let file = |name: &str| Attachment::new(name.into(), b"a".to_vec(), None).unwrap();
        let (one, two) = (file("a.txt"), file("a.txt"));
        let (files, text) = (vec![one.key.clone()], "Hi".to_owned());
        let quote = Quote::parse(&json!({"author": "user", "excerpt": "Hi", "row_id": 4}));
        let returned = Returned {
            submission: "s".into(),
            text,
            files,
            kept: Vec::new(),
            quote: quote.clone(),
            is_stored: true,
        };
        assert!(returned.is_same("Hi", std::slice::from_ref(&one), &[], &quote));
        assert!(!returned.is_same("Hi you", std::slice::from_ref(&one), &[], &quote));
        assert!(!returned.is_same("Hi", std::slice::from_ref(&one), &[], &None), "it answers nothing now");
        for files in [vec![], vec![two.clone()], vec![one, two]] {
            assert!(!returned.is_same("Hi", &files, &[], &quote));
        }
    }
}
