//! The open chat: its messages, what Hermes does now, its questions, and the composer.

mod access;
mod answer;
mod background;
pub mod cards;
mod files_at;
mod find;
pub mod guard;
mod limits;
mod recall;
pub mod resend;
mod retry;
mod rewrite;
mod run;
mod schedule;
mod space;
mod todo;
mod waiting;

use crate::{
    ago::now,
    api::Session,
    attachment::{Attachment, readable_size},
    device, effect,
    files::Files,
    gateway::{Gateway, Refusal, Subscription},
    highlight::{self, Colors},
    history::History,
    lazy::{Heights, LazyColumn},
    limits::{Limits, Why},
    models::{Catalog, Choice, ModelPicker, Picked, Selection},
    preferences::Preferences,
    projects::Home,
    refs::{self, Kept, Part},
    secret::{self, Fields, SecretEvent},
    store,
    theme::{
        Theme, beside_text, code_block_button, code_block_with_button, icon_slot, loader, message_box,
        model_icon, paperclip_icon, push_icon, selectable, stop_icon, title_tooltip,
    },
    transcript::{
        self, Change, Event, Item, Lost, Phase, Prompt, PromptKind, Queued, Secret, Tool, ToolState,
        Transcript,
    },
    work,
};
pub use access::{MOVED, is_hidden, visible};
pub use answer::Unsent;
use answer::{AnswerBox, Receipt};
use anyhow::{Result, anyhow, bail};
use background::Background;
use cards::{
    Asking, card_area, card_button, card_buttons, card_id, card_parts, card_title, least_height, rows_height,
    rows_width, scroll_box, scrolling_rows,
};
use find::Finder;
use futures::channel::oneshot;
use gpui::{
    Anchor, AnyElement, App, ClickEvent, ClipboardEntry, ClipboardItem, Context, Div, Entity, EventEmitter,
    ExternalPaths, Focusable, FontWeight, Hsla, PathPromptOptions, Pixels, Rems, SharedString, Stateful,
    StyleRefinement, Task, WeakEntity, Window, div, img, prelude::*, px, rems,
};
use gpui_kit::{
    base::{SelectableText, TextView, TextViewState},
    component::{
        ActiveTheme, Disableable, Icon, IconName, Sizable,
        button::{Button, ButtonVariants},
        clipboard::Clipboard,
        input::{Escape, InputEvent, TextareaState},
        message_scroller::{MessageScroller, MessageScrollerState},
        popover::Popover,
        tooltip::Tooltip,
    },
};
use guard::{Look, guard};
use resend::Resends;
use rewrite::Editing;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use space::{Share, Wants};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

/// A small button is this high, and as wide if it has only an icon.
const BUTTON: Rems = rems(1.5);

/// The space between the buttons below the text.
const GAP: Rems = rems(0.25);

/// How wide the button of the model is when only its sign is there.
const MODEL_SIGN: Rems = rems(1.875);

/// In less space than this, nothing could be read of the name of a model.
const LEAST_MODEL: Rems = rems(4.5);

/// How many stored rows are read at once.
const PAGE: usize = 60;

/// The same while the whole chat is searched. Hermes gives no more.
const LARGE_PAGE: usize = 500;

/// Older rows are read when the user is this close to the oldest entry.
const NEAR_START: usize = 3;

/// How many entries above the drawn ones have their replies formatted already, for a user who scrolls up.
const FORMATTED_ABOVE: usize = 30;

/// How much text of the newest replies is formatted before a chat is drawn. It fills a tall window.
const FORMATTED_FIRST: usize = 12_000;

/// How long a chat waits for that at most.
const MAX_FORMATTING: Duration = Duration::from_millis(200);

/// A message in the queue can be opened if it has more characters than surely fit in its two lines.
const SHORT_QUEUED: usize = 80;

/// In a narrower queue, the buttons take only the space that they need.
const WIDE_QUEUE: Rems = rems(24.);

/// How high the messages of the queue can get before they scroll.
const MOST_QUEUE: Rems = rems(13.75);

/// What the queue has around its messages: its title, the space and the line.
const AROUND_QUEUE: Rems = rems(2.125);

/// How long the app says that a message couldn't be pushed.
const PUSH_NOTE: Duration = Duration::from_secs(6);

const STAYS_QUEUED: &str = "Must wait its turn";

/// Why a message that waits didn't get into the running turn.
#[derive(Debug, PartialEq)]
enum PushFailure {
    /// The turn can't take it, so it waits as before.
    Waits,
    Started,
    /// Hermes did nothing for another reason.
    Refused,
    /// Hermes may have done it.
    Unsure,
}

impl PushFailure {
    fn of(error: &anyhow::Error) -> Self {
        match error.downcast_ref::<Refusal>() {
            Some(refusal) if refusal.is_sure() => match refusal.message.as_str() {
                "steer_unavailable" | "session_idle" => Self::Waits,
                "admission_started" => Self::Started,
                _ => Self::Refused,
            },
            _ => Self::Unsure,
        }
    }
}

/// Two machines or two profiles can have a chat with the same id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChatKey {
    pub machine: SharedString,
    pub profile: SharedString,
    /// It is empty for a chat that Hermes doesn't have yet.
    pub id: SharedString,
}

impl ChatKey {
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
    /// The user wrote something.
    Sent,
    /// A message may not have reached Hermes, and is where the user writes again.
    NotSent,
    /// The chat was read, or its access to this computer changed.
    Changed,
}

/// What the text of a message is if the user only adds images.
const IMAGE_QUESTION: &str = "What do you see in this image?";

pub struct ChatView {
    pub key: ChatKey,
    title: SharedString,
    gateway: Option<Arc<Gateway>>,
    /// Why there is no connection.
    problem: Option<SharedString>,
    /// The gateway's name for the chat, which can differ from the one in the list.
    session_id: String,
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
    taken_back: Option<String>,
    /// Finds out what became of the message that the app has a copy of.
    looking: Option<Task<()>>,
    /// The failure that the chat stopped at, as it is drawn.
    card: Option<retry::Card>,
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
    open_queued: HashSet<String>,
    /// The messages in the queue that are being cancelled, by their id.
    cancelling: HashSet<String>,
    /// Those that are being handed to the running turn, by their id.
    pushing: HashSet<String>,
    /// Why one wasn't, for a moment, with what takes it away.
    push_note: Option<(SharedString, Task<()>)>,
    model: Selection,
    catalog: Option<Arc<Catalog>>,
    picker: Option<Entity<ModelPicker>>,
    /// Entries whose details are shown.
    expanded: HashSet<u64>,
    scroller: Entity<MessageScrollerState>,
    messages: Entity<Messages>,
    /// Since when the first messages wait until their text is formatted.
    formatting: Option<Instant>,
    ticking: Option<Task<()>>,
    /// What Hermes did when the messages were drawn last, and whether a turn was lost.
    last_phase: (Phase, bool),
    loading: Loading,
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
    /// Choices picked for a question that takes more than one.
    picks: BTreeSet<usize>,
    /// The new routines that the user doesn't want, each with the id of its prompt. So they stay when the
    /// prompt comes again, and count for no other one.
    unticked: BTreeSet<(String, u64)>,
    /// The prompt whose answer is on its way.
    answering: Option<String>,
    /// Where the user types what the first prompt asks for, if that is secret.
    fields: Option<Entity<Fields>>,
    is_stopping: bool,
    /// What goes on besides the turn.
    background: Background,
    /// The to-do list of Hermes.
    plan: todo::Plan,
    /// How high its parts were, which decides how high they can get.
    sizes: space::Drawn,
    /// How many lines the message box has at most now.
    rows: usize,
}

/// A reply as it is drawn.
#[derive(Default)]
pub struct Reply {
    /// Long text is split, so that only what is in view has to be laid out.
    pub parts: Rc<[ReplyPart]>,
    pub heights: Rc<RefCell<Heights>>,
}

pub enum ReplyPart {
    Text { text: String, state: Entity<TextViewState>, colors: Rc<Colors> },
    File(String),
    Remote(String),
}

/// A message of the user as it is drawn.
#[derive(Clone)]
struct Question {
    files: Rc<[String]>,
    text: SharedString,
}

/// A message that went back to where the user writes, since its receipt didn't come.
struct Returned {
    submission: String,
    text: String,
    /// The keys of its files.
    files: Vec<String>,
    kept: Vec<Kept>,
    /// Hermes has it among its rows.
    is_stored: bool,
}

impl Returned {
    fn is_same(&self, text: &str, files: &[Attachment], kept: &[Kept]) -> bool {
        *text == self.text && self.kept == kept && files.iter().map(|it| &it.key).eq(&self.files)
    }
}

#[derive(PartialEq)]
enum Loading {
    Busy,
    Done,
    Failed(SharedString),
}

/// What is read when a chat opens.
struct Opened {
    snapshot: Value,
    subscription: Option<Subscription>,
    page: Page,
    /// Those of the running turn.
    events: Vec<Event>,
    /// Those that this app hasn't seen, if no turn runs.
    missed: Vec<Event>,
    last_seq: u64,
}

/// The last event of a chat that this app has seen: the count that it belongs to, and its number there.
type Heard = Option<(String, u64)>;

#[derive(PartialEq)]
pub struct Page {
    rows: Vec<Value>,
    older: Option<String>,
}

impl Page {
    /// Reads the newest messages of a chat, without following it.
    pub async fn read_ahead(gateway: &Gateway, key: &ChatKey) -> Result<Self> {
        read_page(
            gateway,
            newest_page(json!({"session_id": key.id.as_str(), "profile": key.profile.as_str()})),
        )
        .await
    }
}

fn newest_page(mut params: Value) -> Value {
    params["order"] = "latest".into();
    params["limit"] = PAGE.into();
    params["inline_images"] = false.into();
    params
}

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
            }
            InputEvent::Blur => {
                this.stop_waiting_for_history();
                this.files_at.close();
                cx.notify();
            }
            _ => {}
        })
        .detach();
        // It doesn't say when only the cursor moves.
        cx.observe(&composer, |this, _, cx| this.look_for_file(false, cx)).detach();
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
        cx.observe(&files, |this, _, cx| this.redraw(cx)).detach();
        cx.observe_global::<Preferences>(|this, cx| {
            // The steps take space or not, and the text may have another size.
            this.replies.values().for_each(|reply| reply.heights.borrow_mut().forget_all());
            this.plan.forget_heights();
            this.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
            cx.notify();
        })
        .detach();
        // The text keeps the colors of the hits.
        cx.observe_global::<Theme>(|this, cx| this.mark_hits(cx)).detach();
        cx.observe_global_in::<History>(window, |this, window, cx| this.recall_arrived(window, cx)).detach();
        cx.observe_self(|this, cx| this.update_card(cx)).detach();
        cx.observe_global::<Resends>(|this, cx| this.copy_changed(cx)).detach();
        let limits = Limits::of(cx);
        cx.observe(&limits, |_, _, cx| cx.notify()).detach();
        // What the user made of a waiting message is only here until it is saved.
        cx.on_release(|this, cx| this.keep_edit(cx)).detach();
        cx.on_app_quit(|this, cx| {
            this.keep_edit(cx);
            store::finish()
        })
        .detach();
        Self {
            session_id: key.id.to_string(),
            key,
            title,
            gateway: None,
            problem: None,
            subscription: None,
            creation: uuid::Uuid::new_v4().to_string(),
            home: None,
            is_preparing: false,
            sending: 0,
            returned: None,
            transcript: Transcript::default(),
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
            scroller,
            messages,
            formatting: None,
            ticking: None,
            last_phase: (Phase::Idle, false),
            loading: Loading::Busy,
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
            picks: BTreeSet::new(),
            unticked: BTreeSet::new(),
            answering: None,
            fields: None,
            is_stopping: false,
            background: Background::default(),
            plan: todo::Plan::default(),
            sizes: space::Drawn::default(),
            rows: space::MOST_ROWS,
        }
    }

    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn status(&self) -> Status {
        self.turn_status().max(self.background.status())
    }

    fn turn_status(&self) -> Status {
        match (&self.transcript.lost, self.transcript.phase) {
            _ if !self.transcript.prompts.is_empty() => Status::Waiting,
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
            && !self.scroller.read(cx).is_scrolled_up()
    }

    /// A new chat that nobody has written in.
    pub fn is_blank(&self, cx: &gpui::App) -> bool {
        self.key.is_new()
            && self.transcript.entries().is_empty()
            && self.attachments.is_empty()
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

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.fields {
            Some(fields) => fields.update(cx, |fields, cx| fields.focus(window, cx)),
            None => self.composer.update(cx, |composer, cx| composer.focus(window, cx)),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.gateway.is_some()
    }

    /// Whether what the user wrote is on its way, and would be lost with the app.
    pub fn is_sending(&self) -> bool {
        self.sending > 0
    }

    /// Whether there is something to come back to after the user leaves the chat.
    pub fn can_be_kept(&self) -> bool {
        !self.key.is_new() && !matches!(self.loading, Loading::Failed(_))
    }

    /// Takes text that wasn't sent the last time.
    pub fn set_draft(&mut self, draft: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.set_value(draft, window, cx));
    }

    /// Shows messages that were read ahead, until the chat itself is read.
    pub fn preview(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.loading == Loading::Busy && self.transcript.entries().is_empty() {
            self.replace_rows(page, cx);
        }
    }

    pub fn connected(&mut self, gateway: Arc<Gateway>, session: Session, cx: &mut Context<Self>) {
        self.resume_access(&gateway, cx);
        self.files_at.reset();
        self.gateway = Some(gateway);
        self.session = Some(session.clone());
        self.files.update(cx, |files, cx| files.connected(session, cx));
        self.problem = None;
        self.has_asked_names = false;
        self.load_history(cx);
        self.open(cx);
    }

    /// Whether an elapsed time is shown.
    fn is_timed(&self) -> bool {
        self.transcript.phase != Phase::Idle || self.background.is_timed()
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
        self.background.clear();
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
    }

    /// Stops the chat's events, and returns the text that wasn't sent.
    pub fn leave(&mut self, cx: &mut Context<Self>) -> (ChatKey, Unsent) {
        self.end_access(device::NOT_OPEN, cx);
        self.gateway = None;
        self.subscription = None;
        // What is still being read isn't for this chat any more, and would follow it again.
        self.reading = Task::ready(());
        self.background.clear();
        self.keep_edit(cx);
        let draft = self.take_draft(cx);
        (self.looking, self.taken_back) = (None, None);
        (self.key.clone(), draft)
    }

    /// The parameters that name this chat, and `more`.
    fn params(&self, mut more: Value) -> Value {
        more["session_id"] = self.session_id.as_str().into();
        more["profile"] = self.key.profile.as_str().into();
        more
    }

    /// Reads the chat and follows its events. This also catches up after a lost connection.
    fn open(&mut self, cx: &mut Context<Self>) {
        self.read(false, cx);
    }

    /// If `can_fail`, the chat is right as it is, and stays so if this doesn't work.
    fn read(&mut self, can_fail: bool, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        if self.key.is_new() {
            self.loading = Loading::Done;
            // The chat says which model it will use.
            self.load_catalog(cx);
            return cx.notify();
        }
        self.loading = Loading::Busy;
        self.early.clear();
        self.is_reading = true;
        let resume = self.params(json!({"omit_messages": true}));
        let page = self.page_params(None);
        let since = self.params(json!({"last_sequence": 0}));
        self.set_older_error(None, cx);
        let heard = self.heard.clone();
        let (sender, opened) = oneshot::channel();
        // It goes on if nobody waits any more, or else the subscription that it gets would never end.
        let reading = async move { sender.send(read_chat(&gateway, resume, page, since, heard).await).ok() };
        cx.background_spawn(reading).detach();
        self.reading = cx.spawn(async move |this, cx| {
            let Ok(opened) = opened.await else { return };
            this.update(cx, |this, cx| {
                this.is_reading = false;
                if let Err(error) = &opened {
                    this.failed_to_open(error, cx);
                }
                match opened {
                    Ok(opened) => this.show(opened, cx),
                    Err(error) if error.downcast_ref::<Refusal>().is_some_and(Refusal::is_not_found) => {
                        this.loading = Loading::Failed("Hermes doesn't have this chat any more.".into());
                        this.chat_is_gone(cx);
                    }
                    Err(_) if can_fail => {
                        this.loading = Loading::Done;
                        let early = std::mem::take(&mut this.early);
                        this.receive(&early, cx);
                    }
                    Err(error) => this.loading = Loading::Failed(error.to_string().into()),
                }
                // Hermes may have asked for the computer meanwhile.
                cx.emit(ChatEvent::Changed);
                this.redraw(cx);
            })
            .ok();
        });
        cx.notify();
    }

    fn show(&mut self, opened: Opened, cx: &mut Context<Self>) {
        let Opened { snapshot, subscription, page, events, missed, last_seq } = opened;
        self.loading = Loading::Done;
        if let Some(id) = snapshot["session_id"].as_str() {
            self.session_id = id.to_owned();
            self.files.update(cx, |files, _| files.set_chat(id));
        }
        self.model.open(&snapshot);
        self.subscription = subscription.map(Arc::new);
        self.look_after(&snapshot, cx);
        self.answering = None;
        self.is_stopping = false;
        self.queue_error = None;
        // What is right already stays as it is, with the user's place in it.
        let last_user_message = transcript::last_user_message(&page.rows);
        let is_same = self.shown.as_ref() == Some(&page) && !page.rows.is_empty();
        self.transcript.take_missed(if missed.is_empty() { &events } else { &missed }, &page.rows);
        if !is_same {
            self.replace_rows(page, cx);
        }
        let shown = self.transcript.entries().len();
        self.transcript.join(&snapshot, &events, last_user_message);
        self.read_todos(&snapshot, &events);
        for event in &events {
            self.follow_work(event, cx);
        }
        self.read_work(cx);
        self.heard = snapshot["replay_epoch"].as_str().map(|epoch| (epoch.to_owned(), last_seq));
        for event in std::mem::take(&mut self.early) {
            if event.session_id == self.session_id && (event.seq > last_seq || event.is_uncounted()) {
                self.remember(&event);
                self.follow_work(&event, cx);
                self.follow_todos(&event);
                self.transcript.apply(&event);
                self.model.follow(&event);
            }
        }
        self.end_todos();
        self.open_reply = self.transcript.open_reply();
        let count = self.transcript.entries().len();
        if !is_same || count != shown || self.transcript.phase != Phase::Idle {
            self.shown = None;
            self.scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
        }
        self.last_phase = (self.transcript.phase, self.transcript.lost.is_some());
        self.find_origin(cx);
        self.tick(cx);
        self.ask_limits(Why::Chosen, cx);
    }

    fn replace_rows(&mut self, page: Page, cx: &mut Context<Self>) {
        // Replies that stay keep their formatted text, so that they don't flicker.
        let mut formatted = HashMap::new();
        for entry in self.transcript.entries().iter().filter(|entry| Some(entry.key) != self.open_reply) {
            if let Item::Assistant(text) = &entry.item
                && let Some(reply) = self.replies.remove(&entry.key)
            {
                formatted.insert(text.clone(), reply);
            }
        }
        if let Some(returned) = &mut self.returned {
            returned.is_stored |=
                page.rows.iter().any(|row| transcript::is_submission(row, &returned.submission));
        }
        let is_first = self.transcript.entries().is_empty();
        self.transcript.replace(&page.rows);
        self.older = page.older.clone();
        self.shown = Some(page);
        self.open_reply = None;
        self.replies.clear();
        self.questions.clear();
        for entry in self.transcript.entries() {
            if let Item::Assistant(text) = &entry.item
                && let Some(reply) = formatted.remove(text)
            {
                self.replies.insert(entry.key, reply);
            }
        }
        if is_first {
            self.format_first(cx);
        }
        self.expanded.clear();
        let count = self.transcript.entries().len();
        self.scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
        self.search_again(cx);
    }

    /// Starts to format the replies that are seen first. Long ones are formatted in the background, and
    /// would make the messages jump if they were drawn before.
    fn format_first(&mut self, cx: &mut Context<Self>) {
        let mut length = 0;
        let replies = self.transcript.entries().iter().rev().filter_map(|entry| match &entry.item {
            Item::Assistant(text) => Some((entry.key, text.clone())),
            _ => None,
        });
        let replies = replies.take_while(|(_, text)| {
            let is_needed = length < FORMATTED_FIRST;
            length += text.len();
            is_needed
        });
        let replies: Vec<_> = replies.collect();
        if !self.is_connected() {
            // Nobody waits for a chat that was read ahead, so it doesn't hold up the window.
            self.reading = cx.spawn(async move |this, cx| {
                for (key, text) in replies {
                    cx.background_executor().timer(Duration::from_millis(5)).await;
                    this.update(cx, |this, cx| this.format(key, &text, cx)).ok();
                }
            });
            return;
        }
        for (key, text) in replies {
            self.format(key, &text, cx);
        }
        self.formatting = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MAX_FORMATTING).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Formats the replies above an entry that is drawn, one after another.
    fn format_above(&mut self, index: usize, cx: &mut Context<Self>) {
        self.drawn = index;
        if self.formatting_above.is_some() || self.unformatted_above().is_none() {
            return;
        }
        self.formatting_above = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(5)).await;
                let has_more = this.update(cx, |this, cx| match this.unformatted_above() {
                    Some((key, text)) => {
                        this.format(key, &text, cx);
                        true
                    }
                    None => {
                        this.formatting_above = None;
                        false
                    }
                });
                if !matches!(has_more, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// The closest one, since the user gets there first.
    fn unformatted_above(&self) -> Option<(u64, String)> {
        let entries = self.transcript.entries();
        // The steps may be hidden, and then don't fill any space.
        let above = entries[..self.drawn.min(entries.len())].iter().rev().filter(|it| !is_step(&it.item));
        above.take(FORMATTED_ABOVE).find_map(|entry| match &entry.item {
            Item::Assistant(text) if !self.replies.contains_key(&entry.key) => {
                Some((entry.key, text.clone()))
            }
            _ => None,
        })
    }

    fn format(&mut self, key: u64, text: &str, cx: &mut Context<Self>) {
        highlight::prepare(text, cx);
        self.replies.entry(key).or_default().update(text, false, cx);
    }

    fn is_formatting(&mut self, cx: &gpui::App) -> bool {
        let Some(since) = self.formatting else { return false };
        let is_parsing =
            |part: &ReplyPart| matches!(part, ReplyPart::Text { state, .. } if state.read(cx).is_parsing());
        if since.elapsed() < MAX_FORMATTING
            && self.replies.values().flat_map(|reply| reply.parts.iter()).any(is_parsing)
        {
            return true;
        }
        self.formatting = None;
        false
    }

    fn page_params(&self, cursor: Option<&str>) -> Value {
        let mut params = newest_page(self.params(json!({})));
        if let Some(cursor) = cursor {
            params["cursor"] = cursor.into();
        }
        if self.finder.is_some() {
            params["limit"] = LARGE_PAGE.into();
        }
        params
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        let (Some(gateway), Some(cursor)) = (self.gateway.clone(), self.older.clone()) else { return };
        if self.is_reading || self.loading != Loading::Done || self.older_error.is_some() {
            return;
        }
        self.is_reading = true;
        let params = self.page_params(Some(&cursor));
        self.reading = cx.spawn(async move |this, cx| {
            let page = read_page(&gateway, params).await;
            this.update(cx, |this, cx| {
                this.is_reading = false;
                match page {
                    Ok(page) => {
                        this.older = page.older;
                        this.shown = None;
                        let count = this.transcript.prepend(&page.rows);
                        this.scroller.update(cx, |scroller, cx| {
                            scroller.prepend(count, cx);
                            // The space above it depends on the entry before.
                            scroller.remeasure_items(count..count + 1, cx);
                        });
                        this.find_origin(cx);
                    }
                    // The rest of the chat can still be used, so only its start says so.
                    Err(error) => this.set_older_error(Some(error.to_string().into()), cx),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn set_older_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        if self.older_error != error {
            self.older_error = error;
            self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(0..1, cx));
        }
    }

    /// Reads the stored rows again if live events were missed. It waits for the end of the turn, and
    /// leaves a user alone who reads further up.
    fn repair(&mut self, cx: &mut Context<Self>) {
        let is_ready = self.transcript.is_stale
            && self.transcript.phase == Phase::Idle
            && self.loading == Loading::Done
            && !self.is_reading
            && !self.scroller.read(cx).is_scrolled_up();
        let Some(gateway) = self.gateway.clone().filter(|_| is_ready) else { return };
        self.is_reading = true;
        let params = self.page_params(None);
        self.reading = cx.spawn(async move |this, cx| {
            let page = read_page(&gateway, params).await;
            this.update(cx, |this, cx| {
                this.is_reading = false;
                // A new turn's text isn't stored yet, so its end tries again.
                if this.transcript.phase == Phase::Idle {
                    this.transcript.is_stale = false;
                    match page {
                        Ok(page) => this.replace_rows(page, cx),
                        Err(error) => this.loading = Loading::Failed(error.to_string().into()),
                    }
                }
                cx.notify();
            })
            .ok();
        });
    }

    /// Takes the events of the connection that the chats share. What Hermes wants from this computer comes
    /// to `serve` instead, for one chat only.
    pub fn receive(&mut self, events: &[Event], cx: &mut Context<Self>) {
        if self.gateway.is_none() {
            // A closed chat isn't connected again until the user opens it, and all is read then.
            return;
        }
        if self.loading == Loading::Busy {
            self.early.extend(events.iter().filter(|event| !event.session_id.is_empty()).cloned());
            return;
        }
        let mut changes = Vec::new();
        let mut is_ours = false;
        let mut has_work_changed = false;
        let before = self.turn_status();
        let phase = self.transcript.phase;
        let was_idle = phase == Phase::Idle;
        let was_stopping = self.is_stopping;
        let mut has_failed = false;
        let provider = self.model.current.as_ref().map(|it| it.provider.clone());
        let id = self.session_id.clone();
        for event in events.iter().filter(|event| event.session_id == id) {
            if event.kind == "session.replay_gap" {
                // The gateway gave up on us, so events are missing.
                return self.open(cx);
            }
            self.remember(event);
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
            has_failed |= event.kind == "error" || event.payload["status"] == "error";
            changes.extend(self.transcript.apply(event));
            self.model.follow(event);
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
        if !was_idle && self.transcript.phase == Phase::Idle {
            self.ask_limits(Why::Turn, cx);
        } else if self.model.current.as_ref().map(|it| &it.provider) != provider.as_ref() {
            self.ask_limits(Why::Chosen, cx);
        }
        match (before, self.turn_status()) {
            (Status::Idle | Status::Working, Status::Waiting) => cx.emit(ChatEvent::Asks),
            (Status::Working | Status::Waiting, Status::Idle) if has_failed => cx.emit(ChatEvent::Failed),
            // The user knows about a stop, and a message that waits starts the next turn at once.
            (Status::Working | Status::Waiting, Status::Idle)
                if !was_idle
                    && !was_stopping
                    && !self.transcript.has_next()
                    && self.transcript.lost.is_none() =>
            {
                cx.emit(ChatEvent::Finished);
            }
            _ => {}
        }
    }

    /// Reads the chat again if Hermes waits for an answer in a turn of another app. That can take long, and until
    /// then nobody would see here what the turn is about.
    fn read_question(&mut self, cx: &mut Context<Self>) {
        // Hermes only repeats these for sure.
        let is_repeated =
            |it: &Prompt| !matches!(it.kind, PromptKind::Secret(_) | PromptKind::Command { .. });
        let prompts = &self.transcript.prompts;
        let is_ready = self.transcript.misses_question
            && !prompts.is_empty()
            && prompts.iter().all(is_repeated)
            && self.loading == Loading::Done
            && !self.is_reading
            // What is on its way has its place until Hermes has it.
            && self.answering.is_none()
            && !self.is_preparing
            && self.transcript.queued.is_empty()
            && !self.scroller.read(cx).is_scrolled_up();
        if is_ready {
            self.transcript.misses_question = false;
            self.read(true, cx);
        }
    }

    /// Remembers how far the events were seen, so that those after it can be asked for.
    fn remember(&mut self, event: &Event) {
        if let Some((_, last)) = &mut self.heard {
            *last = event.seq.max(*last);
        }
    }

    fn changed(&mut self, changes: Vec<Change>, cx: &mut Context<Self>) {
        if !changes.is_empty() {
            self.shown = None;
        }
        let (edits, mut updated) = edits(changes);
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
        self.scroller.update(cx, |scroller, cx| {
            for index in updated {
                scroller.remeasure_items(index..index + 1, cx);
            }
        });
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
        self.change_arrived(cx);
        self.repair(cx);
        self.tick(cx);
        self.search_again(cx);
        // The buttons of the last message depend on what Hermes does.
        let phase = (self.transcript.phase, self.transcript.lost.is_some());
        if std::mem::replace(&mut self.last_phase, phase) != phase {
            self.redraw(cx);
        }
        cx.notify();
    }

    fn is_live(&self) -> bool {
        self.gateway.is_some() && self.loading == Loading::Done
    }

    /// Whether files go with the next message.
    fn has_files(&self) -> bool {
        !self.attachments.is_empty() || !self.kept.is_empty()
    }

    fn is_ready(&self) -> bool {
        self.is_live() && !self.is_preparing && self.attaching == 0
    }

    /// Sends the composer's text, as an answer if Hermes waits for one.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_returned(window, cx);
        let text = self.composer.read(cx).value().trim().to_owned();
        let question = self.answered_question().cloned();
        let has_more = if question.is_some() { !self.picks.is_empty() } else { self.has_files() };
        if !self.is_ready() || self.is_box_unsure() || (text.is_empty() && !has_more) {
            return;
        }
        if question.is_some() && (self.answering.is_some() || !self.has_read_question(window, cx)) {
            return;
        }
        self.stop_waiting_for_history();
        self.files_at.close();
        if self.is_changing_queued() {
            return self.save_queued(text, window, cx);
        }
        cx.emit(ChatEvent::Sent);
        if let Some(prompt) = question {
            self.answer_box.send(&prompt.id, &text);
            self.answer_question(&prompt, text, cx);
        } else if self.editing.is_some() {
            return self.finish_edit(text, window, cx);
        } else {
            self.send(text, window, cx);
        }
        self.composer.update(cx, |composer, cx| composer.set_value("", window, cx));
    }

    fn send(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.send_message(text, true, window, cx);
    }

    /// The history gets the text once Hermes has it, if the user `is_typed` it.
    fn send_message(&mut self, text: String, is_typed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(gateway), Some(session)) = (self.gateway.clone(), self.session.clone()) else { return };
        let attachments = std::mem::take(&mut self.attachments);
        let kept = std::mem::take(&mut self.kept);
        self.attach_error = None;
        self.rewrite_error = None;
        self.queue_error = None;
        let submission = uuid::Uuid::new_v4().to_string();
        let mut params = self.params(json!({"submission_id": submission}));
        let creation = self.key.is_new().then(|| {
            let mut creation =
                json!({"request_id": self.creation, "source": "gui", "profile": self.key.profile.as_str()});
            if let Some(choice) = &self.model.wanted {
                creation["model"] = choice.model.as_str().into();
                creation["provider"] = choice.provider.as_str().into();
            }
            creation
        });
        let home = self.home.clone();
        self.is_preparing = creation.is_some() || !attachments.is_empty();
        self.sending += 1;
        self.returned = None;
        self.files.update(cx, |files, _| attachments.iter().for_each(|it| files.add_own(it)));
        let references = kept.iter().map(Kept::shown).chain(attachments.iter().map(Attachment::reference));
        let references = references.collect::<Vec<_>>();
        let shown = with_references(&references, &text);
        let changes = self.transcript.send(&submission, shown, now());
        self.changed(changes, cx);
        self.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        let subscription = self.subscription.clone();
        let profile = (self.key.machine.clone(), self.key.profile.clone());
        cx.spawn_in(window, async move |this, cx| {
            // The message is sent even if the user goes to another chat meanwhile.
            let sending = async {
                let mut unseen = None;
                if let Some(creation) = creation {
                    let snapshot = create(&gateway, creation, home).await?;
                    params["session_id"] = snapshot["session_id"].clone();
                    // It stays here, until the message is sent, if the chat is closed already.
                    unseen = Subscription::new(&gateway, &snapshot, &params["profile"]);
                    this.update(cx, |this, cx| this.created(&snapshot, unseen.take(), cx)).ok();
                }
                let upload = Upload { gateway: &gateway, session: &session, message: &mut params };
                upload.run(&kept, &attachments, &text, cx).await?;
                let result = gateway.call("prompt.submit", params).await;
                drop((unseen, subscription));
                result
            };
            let result = sending.await;
            if result.is_ok() && is_typed {
                cx.update(|_, cx| History::add(&gateway, profile, &text, cx)).ok();
            }
            this.update_in(cx, |this, window, cx| {
                this.is_preparing = false;
                this.sending -= 1;
                cx.notify();
                let error = match result {
                    Ok(receipt) => {
                        let id = receipt["admission_id"].as_str().unwrap_or_default();
                        let changes = this.transcript.accepted(&submission, id);
                        return this.changed(changes, cx);
                    }
                    Err(error) => format!("Your message may not have been sent. {error}"),
                };
                let changes = this.transcript.send_failed(&submission, error);
                this.changed(changes, cx);
                let files = attachments.iter().map(|it| it.key.clone()).collect();
                this.returned = Some(Returned {
                    submission,
                    text: text.clone(),
                    files,
                    kept: kept.clone(),
                    is_stored: false,
                });
                this.draft_files().splice(0..0, attachments);
                this.give_back(text, kept, window, cx);
                cx.emit(ChatEvent::NotSent);
            })
            .ok();
        })
        .detach();
    }

    /// Puts a message that wasn't sent back to where the user writes.
    fn give_back(&mut self, text: String, kept: Vec<Kept>, window: &mut Window, cx: &mut Context<Self>) {
        if self.put_aside(&text, &kept) {
            return;
        }
        self.kept.splice(0..0, kept);
        self.composer.update(cx, |composer, cx| {
            // The user may have written more meanwhile.
            let both = [text, composer.value().to_string()].join("\n\n");
            composer.set_value(both.trim().to_owned(), window, cx);
        });
    }

    /// Hermes got a message although its receipt was lost, and the chat shows it. So it leaves the box, or Enter would
    /// send it twice. If the user changed anything of it, it stays.
    fn drop_returned(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // What is behind an answer or an edit comes back first.
        let is_in_box = !self.answer_box.is_open() && self.editing.is_none();
        let has_arrived = |it: &mut Returned| it.is_stored || self.transcript.has(&it.submission);
        let Some(returned) = self.returned.take_if(|it| is_in_box && has_arrived(it)) else { return };
        if returned.is_same(&self.composer.read(cx).value(), &self.attachments, &self.kept) {
            self.attachments.clear();
            self.kept.clear();
            self.composer.update(cx, |composer, cx| composer.set_value("", window, cx));
        }
    }

    /// Hermes has the chat now, and its events come from here on.
    fn created(&mut self, snapshot: &Value, subscription: Option<Subscription>, cx: &mut Context<Self>) {
        self.session_id = snapshot["session_id"].as_str().unwrap_or_default().to_owned();
        self.files.update(cx, |files, _| files.set_chat(&self.session_id));
        self.model.open(snapshot);
        self.subscription = subscription.map(Arc::new);
        let seq = snapshot["last_sequence"].as_u64().unwrap_or(0);
        self.heard = snapshot["replay_epoch"].as_str().map(|epoch| (epoch.to_owned(), seq));
        self.key.id = self.session_id.clone().into();
        self.files.update(cx, |files, _| files.set_owner(self.key.clone()));
        self.origin = run::Origin::Chat;
        cx.emit(ChatEvent::Created);
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let (Some(gateway), Some(generation)) = (self.gateway.clone(), self.transcript.generation) else {
            return;
        };
        self.is_stopping = true;
        cx.notify();
        let params = self.params(json!({"execution_generation": generation}));
        cx.spawn(async move |this, cx| {
            if gateway.call("session.interrupt", params).await.is_err() {
                // The turn may have ended meanwhile, so look at what is true now.
                this.update(cx, |this, cx| this.open(cx)).ok();
            }
        })
        .detach();
    }

    /// Takes a message out of the queue. If its turn started meanwhile, Hermes stops it.
    fn cancel_queued(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone().filter(|_| !self.pushing.contains(&id)) else { return };
        self.cancelling.insert(id.clone());
        self.queue_error = None;
        cx.notify();
        let params = self.params(json!({"admission_id": id}));
        cx.spawn(async move |this, cx| {
            let result = gateway.call("prompt.cancel", params).await;
            this.update(cx, |this, cx| {
                this.cancelling.remove(&id);
                match result {
                    Ok(_) => {
                        let changes = this.transcript.cancelled(&id);
                        this.changed(changes, cx);
                    }
                    Err(error) => {
                        this.queue_error =
                            Some(format!("Couldn't confirm that the message was cancelled. {error}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The message with the arrow, also if it can't be pushed. The others wait until it is their turn.
    fn next_to_push(&self) -> Option<&Queued> {
        let is_running = self.transcript.phase == Phase::Working && !self.is_stopping;
        self.transcript.top(&self.pushing).filter(|it| is_running && it.has_controls)
    }

    fn is_pushing(&self, message: &Queued) -> bool {
        message.is_pushed || message.id.as_ref().is_some_and(|id| self.pushing.contains(id))
    }

    /// Hands a message in the queue to the running turn, which goes on. What became of it comes with the queue.
    fn push_queued(&mut self, id: String, cx: &mut Context<Self>) {
        let message = self.next_to_push().filter(|it| it.id.as_ref() == Some(&id));
        let can_push = message.is_some_and(|it| it.can_push) && !self.cancelling.contains(&id);
        let Some(gateway) = self.gateway.clone().filter(|_| can_push) else { return };
        if !self.pushing.insert(id.clone()) {
            return;
        }
        self.queue_error = None;
        self.push_note = None;
        cx.notify();
        let params = self.params(json!({"admission_id": id}));
        cx.spawn(async move |this, cx| {
            let result = gateway.call("prompt.steer_queued", params).await;
            this.update(cx, |this, cx| {
                this.pushing.remove(&id);
                if let Err(error) = result {
                    this.push_failed(&id, &error, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn push_failed(&mut self, id: &str, error: &anyhow::Error, cx: &mut Context<Self>) {
        match PushFailure::of(error) {
            PushFailure::Waits => self.note_push(STAYS_QUEUED, cx),
            // It has left the queue, or does so any moment.
            PushFailure::Started => {
                if self.transcript.queued.iter().any(|it| it.id.as_deref() == Some(id)) {
                    self.note_push("It runs already", cx);
                }
            }
            PushFailure::Refused => {
                self.queue_error = Some(format!("Can't push the message. It stays queued. {error}").into());
            }
            // Hermes may have it, so look at what is true, and never send it again.
            PushFailure::Unsure => self.open(cx),
        }
    }

    fn note_push(&mut self, note: &'static str, cx: &mut Context<Self>) {
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PUSH_NOTE).await;
            this.update(cx, |this, cx| {
                this.push_note = None;
                cx.notify();
            })
            .ok();
        });
        self.push_note = Some((note.into(), timer));
    }

    fn resume_queue(&mut self, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.queue_error = None;
        cx.notify();
        let params = self.params(json!({}));
        cx.spawn(async move |this, cx| {
            // The gateway tells every app when it goes on.
            let Err(error) = gateway.call("prompt.resume_queue", params).await else { return };
            this.update(cx, |this, cx| {
                this.queue_error = Some(format!("Can't resume the queue. {error}").into());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Tells Hermes that the user has seen the lost turn, so that it goes on with what waits.
    fn dismiss_lost(&mut self, lost: &Lost, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.is_dismissing = true;
        if let Some(lost) = &mut self.transcript.lost {
            lost.error = None;
        }
        cx.notify();
        let id = lost.id.clone();
        let params = self.params(json!({"admission_id": id, "execution_generation": lost.generation}));
        cx.spawn(async move |this, cx| {
            let result = gateway.call("prompt.resolve_unknown", params).await;
            this.update(cx, |this, cx| {
                this.is_dismissing = false;
                match result {
                    Ok(_) => {
                        this.transcript.dismissed(&id);
                        this.changed(Vec::new(), cx);
                    }
                    Err(error) => {
                        // It may be dismissed elsewhere or held by now, so look at what is true. If the user
                        // still can dismiss it, the card says why it didn't work.
                        let error = format!("Can't dismiss this. Try again. {error}");
                        this.transcript.dismiss_failed(&id, error);
                        this.open(cx);
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn question(&self) -> Option<&Prompt> {
        self.transcript.prompts.first().filter(|prompt| matches!(prompt.kind, PromptKind::Question { .. }))
    }

    /// Whether the user could read what Hermes asks, so that what was typed can be the answer.
    fn has_read_question(&self, window: &Window, cx: &mut Context<Self>) -> bool {
        self.asked.as_ref().is_some_and(|look| look.update(cx, |look, _| look.is_read(window)))
    }

    /// The first prompt, if it asks for something secret.
    fn secret(&self) -> Option<&Prompt> {
        self.transcript.prompts.first().filter(|prompt| matches!(prompt.kind, PromptKind::Secret(_)))
    }

    /// Has the right fields for the first prompt.
    fn update_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.secret() else {
            self.fields = None;
            return;
        };
        let PromptKind::Secret(secret) = &prompt.kind else { return };
        if let Some(fields) = self.fields.clone().filter(|fields| fields.read(cx).id == prompt.id) {
            let is_live = self.is_live();
            return fields.update(cx, |fields, cx| fields.set_live(is_live, cx));
        }
        let (id, secret) = (prompt.id.clone(), secret.clone());
        let fields = cx.new(|cx| Fields::new(id, secret, window, cx));
        cx.subscribe_in(&fields, window, |this, fields, SecretEvent(value), window, cx| {
            // To skip it can't do any harm.
            if !this.is_live() || !value.is_empty() && !this.has_read_question(window, cx) {
                return;
            }
            let Some(gateway) = this.gateway.clone() else { return };
            let id = fields.read(cx).id.clone();
            // There is no reply. If the connection is lost right now, Hermes asks again.
            gateway.respond(&id, value);
            this.transcript.settle(&id);
            this.fields = None;
            this.changed(Vec::new(), cx);
            this.focus(window, cx);
        })
        .detach();
        // Somebody who writes a message goes on with it.
        let composer = self.composer.read(cx);
        if composer.focus_handle(cx).is_focused(window) && composer.value().is_empty() {
            fields.update(cx, |fields, cx| fields.focus(window, cx));
        }
        self.fields = Some(fields);
    }

    fn answer_question(&mut self, prompt: &Prompt, typed: String, cx: &mut Context<Self>) {
        let answer = match &prompt.kind {
            PromptKind::Question { is_multiple: true, .. } => {
                let picked = self.picks.iter().filter_map(|index| prompt.choices.get(*index));
                let all: Vec<_> = picked.chain((!typed.is_empty()).then_some(&typed)).collect();
                json!(all).to_string()
            }
            _ => typed,
        };
        self.answer(prompt, "clarify.respond", json!({"answer": answer}), cx);
    }

    fn answer(&mut self, prompt: &Prompt, method: &'static str, answer: Value, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.answering = Some(prompt.id.clone());
        cx.notify();
        let mut params = self.params(answer);
        params["prompt_id"] = prompt.id.as_str().into();
        params["execution_generation"] = prompt.generation.into();
        let id = prompt.id.clone();
        cx.spawn(async move |this, cx| {
            let result = gateway.call(method, params).await;
            this.update(cx, |this, cx| match result {
                Ok(answer) => {
                    // It can be answered elsewhere already, or be over.
                    let is_over = answer["status"] == "already_resolved";
                    this.answer_box.settle(&id, if is_over { Receipt::Refused } else { Receipt::Taken });
                    this.transcript.settle(&id);
                    this.changed(Vec::new(), cx);
                }
                // It may be answered elsewhere or too late, so look at what is true now.
                Err(error) => {
                    let is_refused = error.downcast_ref::<Refusal>().is_some_and(Refusal::is_sure);
                    this.answer_box.settle(&id, if is_refused { Receipt::Refused } else { Receipt::Lost });
                    this.open(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: true, directories: false, multiple: true, prompt: None };
        let paths = cx.prompt_for_paths(options);
        cx.spawn(async move |this, cx| {
            let paths = paths.await;
            this.update(cx, |this, cx| match paths {
                Ok(Ok(Some(paths))) => this.attach_paths(paths, cx),
                Ok(Err(error)) => {
                    this.attach_error = Some(format!("Can't show the file picker: {error:#}").into());
                    cx.notify();
                }
                // The user closed the picker.
                Ok(Ok(None)) | Err(_) => {}
            })
            .ok();
        })
        .detach();
    }

    fn attach_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let read = move || paths.iter().map(|path| Attachment::read(path)).collect();
        self.attach(read, cx);
    }

    /// Takes images and files from the clipboard. If there are none, the composer pastes the text.
    fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let has_text = item.text().is_some_and(|text| !text.trim().is_empty());
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => {
                    self.attach_paths(paths.paths().to_vec(), cx);
                    return true;
                }
                // Programs that copy text often add a picture of it.
                ClipboardEntry::Image(image) if !has_text => {
                    let image = image.clone();
                    let name = format!("Pasted image.{}", image.format.extension());
                    self.attach(move || vec![Attachment::new(name, image.bytes, None)], cx);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn attach(
        &mut self,
        read: impl FnOnce() -> Vec<Result<Attachment>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let is_changing = self.is_changing_queued();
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

    /// Reads which models there are.
    fn load_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        let params = match self.key.is_new() {
            true => json!({"profile": self.key.profile.as_str()}),
            false => self.params(json!({})),
        };
        cx.spawn(async move |this, cx| {
            let answer = gateway.call("model.options", params).await;
            this.update(cx, |this, cx| {
                if let Ok(answer) = &answer
                    && this.key.is_new()
                {
                    this.limits_arrived(answer, cx);
                }
                let catalog = match answer {
                    Ok(answer) => Ok(Arc::new(Catalog::parse(&answer))),
                    Err(error) => Err(format!("Can't read the models: {error}").into()),
                };
                if let Ok(catalog) = &catalog {
                    this.catalog = Some(catalog.clone());
                    if this.key.is_new() {
                        this.model.use_default(catalog);
                    }
                }
                if let Some(picker) = &this.picker {
                    picker.update(cx, |picker, cx| picker.set_catalog(catalog, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What new chats use may have changed in the settings. One that isn't begun shows it, unless the user picked
    /// a model there.
    pub fn default_changed(&mut self, catalog: &Arc<Catalog>, cx: &mut Context<Self>) {
        if !self.key.is_new() || self.is_preparing {
            return;
        }
        self.catalog = Some(catalog.clone());
        self.model.current = catalog.for_new_chats().cloned();
        cx.notify();
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.model.wanted.clone().or(self.model.current.clone());
        let catalog = self.catalog.clone();
        let picker = cx.new(|cx| ModelPicker::new(catalog, current, window, cx));
        cx.subscribe_in(&picker, window, |this, _, Picked(choice), window, cx| {
            this.picker = None;
            this.focus(window, cx);
            this.set_model(choice.clone(), None, cx);
        })
        .detach();
        self.picker = Some(picker);
        // The models may have changed since they were read.
        self.load_catalog(cx);
    }

    /// Changes the model of this chat only. `token` is there if the user confirmed the change.
    fn set_model(&mut self, choice: Choice, token: Option<String>, cx: &mut Context<Self>) {
        cx.notify();
        self.model.error = None;
        self.model.question = None;
        self.model.is_deferred = false;
        // In a new chat, a pick of the default holds too if the default changes.
        let is_current = self.model.current.as_ref() == Some(&choice);
        if !self.key.is_new() && self.model.wanted.is_none() && is_current {
            return;
        }
        self.model.wanted = Some(choice.clone());
        self.ask_limits(Why::Chosen, cx);
        if self.key.is_new() {
            return;
        }
        let Some(gateway) = self.gateway.clone() else { return };
        cx.spawn(async move |this, cx| {
            let mut payload = json!({"model": choice.model.as_str(), "provider": choice.provider.as_str()});
            if let Some(token) = token {
                payload["confirm"] = token.into();
            }
            let mut result = Err(anyhow!("The chat changes all the time."));
            for _ in 0..3 {
                match try_mutate(&this, &gateway, "model", payload.clone(), cx).await {
                    Ok(None) => {}
                    Ok(Some(answer)) => {
                        result = Ok(answer);
                        break;
                    }
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
            this.update(cx, |this, cx| {
                // The user may have picked another one since.
                let is_latest = this.model.wanted.as_ref() == Some(&choice);
                match result {
                    Ok(answer) if is_latest => this.model.answer(choice, &answer),
                    Ok(answer) => this.model.fence(&answer),
                    Err(error) if is_latest => {
                        this.model.wanted = None;
                        let reason = match error.to_string().as_str() {
                            "model_resolution_failed" => "Hermes can't use it.".to_owned(),
                            other => other.to_owned(),
                        };
                        this.model.error = Some(
                            format!("The model is still the old one. {}: {reason}", choice.model).into(),
                        );
                    }
                    Err(_) => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, index: usize, key: u64, cx: &mut Context<Self>) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(index..index + 1, cx));
        cx.notify();
    }

    fn entry(&mut self, index: usize, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        if index < NEAR_START {
            self.load_older(cx);
        }
        self.format_above(index, cx);
        let Some(entry) = self.transcript.entries().get(index) else { return div().into_any_element() };
        let key = entry.key;
        let shows_steps = Preferences::of(cx).shows_steps;
        if !shows_steps && is_step(&entry.item) {
            let older = if index == 0 { self.older_failure(theme, cx) } else { None };
            return column().children(older).into_any_element();
        }
        let content = match &entry.item {
            Item::User(text) | Item::Said(text) => {
                let question = self.questions.entry(key).or_insert_with(|| {
                    let (files, text) = refs::split_message(text);
                    Question { files: files.into(), text: text.into() }
                });
                let Question { files: paths, text } = question.clone();
                let files = self.files.update(cx, |files, cx| {
                    let paths = paths.iter().enumerate();
                    paths.map(|(index, path)| files.element((key, index), path, false, theme, cx)).collect()
                });
                let marks = self.marks(key, theme);
                let text = (!text.is_empty()).then(|| {
                    let text = selectable(("message", key), text).highlights(marks.all);
                    match marks.revealed {
                        Some(range) => text.reveal_range(range),
                        None => text,
                    }
                });
                user_message(files, text, self.rewrite_buttons(index, cx), theme).into_any_element()
            }
            Item::Assistant(text) => {
                let is_open = self.open_reply == Some(key);
                if !self.replies.contains_key(&key) {
                    let text = text.clone();
                    self.replies.entry(key).or_default().update(&text, is_open, cx);
                }
                let reply = &self.replies[&key];
                let parts = reply.parts.clone();
                let files = self.files.clone();
                let block = move |index: usize, _: &mut Window, cx: &mut gpui::App| {
                    let mut file = |path: &str, is_remote| {
                        files.update(cx, |files, cx| files.element((key, index), path, is_remote, theme, cx))
                    };
                    let is_text = |index: usize| matches!(parts[index], ReplyPart::Text { .. });
                    let block = match &parts[index] {
                        ReplyPart::Text { state, colors, .. } => {
                            reply_text(state, colors, theme, cx).into_any_element()
                        }
                        ReplyPart::File(path) => file(path, false),
                        ReplyPart::Remote(url) => file(url, true),
                    };
                    div()
                        .w_full()
                        .when(index > 0, |it| match is_text(index) && is_text(index - 1) {
                            // As much as between the paragraphs of one text.
                            true => it.pt(rems(0.75)),
                            false => it.pt_2(),
                        })
                        .child(block)
                        .into_any_element()
                };
                LazyColumn::new(reply.heights.clone(), block).into_any_element()
            }
            Item::Thinking(text) => self.thought(index, key, text, theme, cx),
            Item::Tool(tool) => self.tool(index, key, tool, theme, cx),
            Item::Notice(line) | Item::News { line, .. } => {
                let whole = if let Item::News { whole, .. } = &entry.item { whole } else { line };
                let row = div().id(("notice", key)).min_w_0().truncate().text_xs().text_color(theme.muted);
                let line = row.tooltip(title_tooltip(whole.clone().into())).child(line.clone());
                div().flex().justify_center().child(line).into_any_element()
            }
            Item::Failure(failure) => self.failed(index, key, failure, theme, cx),
            Item::Error(text) => card(theme.error)
                .text_color(theme.error)
                .child(selectable(("error", key), text.clone()))
                .into_any_element(),
        };
        let older = if index == 0 { self.older_failure(theme, cx) } else { None };
        // Tools and thoughts that follow each other are lines of one list. The space depends on what is
        // above and not below, so that a new entry doesn't move the one before it.
        let entries = self.transcript.entries();
        let is_line_here = is_step(&entries[index].item);
        let is_after_line = shows_steps && index > 0 && is_step(&entries[index - 1].item);
        let is_question = matches!(entries[index].item, Item::User(_) | Item::Said(_));
        column()
            .when(!is_line_here, |it| it.pb_3())
            // Each question starts a new part of the chat.
            .when(is_question && !is_after_line, |it| it.pt_3())
            .when(!is_line_here && is_after_line, |it| it.pt_3())
            .when(is_line_here && self.expanded.contains(&key), |it| it.pb_2())
            .children(older)
            .child(content)
            .into_any_element()
    }

    /// A row that shows more when it is clicked.
    fn fold(
        &self,
        (index, key): (usize, u64),
        icon: AnyElement,
        name: SharedString,
        summary: SharedString,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let is_open = self.expanded.contains(&key);
        div()
            .id(("fold", key))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_0p5()
            .rounded_md()
            .text_xs()
            .cursor_pointer()
            .hover(|style| style.bg(theme.hover))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(index, key, cx)))
            .child(icon_slot().child(icon))
            .child(
                div().flex_none().max_w(rems(16.25)).truncate().font_weight(FontWeight::MEDIUM).child(name),
            )
            .child(div().flex_1().min_w_0().truncate().text_color(theme.muted).child(summary))
            .child(
                beside_text().child(
                    Icon::new(if is_open { IconName::ChevronDown } else { IconName::ChevronRight })
                        .xsmall()
                        .text_color(theme.muted),
                ),
            )
    }

    fn thought(
        &self,
        index: usize,
        key: u64,
        text: &str,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The newest line, which moves while Hermes thinks.
        let last_line = text.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or_default();
        let last_line = last_line.trim().trim_matches('*').to_owned();
        let icon = Icon::new(IconName::Asterisk).xsmall().text_color(theme.muted).into_any_element();
        div()
            .child(self.fold((index, key), icon, "Thought".into(), last_line.into(), theme, cx))
            .when(self.expanded.contains(&key), |thought| {
                thought.child(
                    div()
                        .ml(rems(0.9375))
                        .mt_1()
                        .pl_4()
                        .border_l_1()
                        .border_color(theme.border)
                        .text_color(theme.muted)
                        .child(
                            TextView::markdown(("thought", key), text.trim().to_owned())
                                .style(theme.markdown(theme.muted)),
                        ),
                )
            })
            .into_any_element()
    }

    fn tool(&self, index: usize, key: u64, tool: &Tool, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let icon = |name, color: Hsla| Icon::new(name).xsmall().text_color(color).into_any_element();
        let icon = match tool.state {
            ToolState::Running => loader(12., theme.accent).into_any_element(),
            ToolState::Done => icon(IconName::Check, theme.success),
            ToolState::Failed => icon(IconName::CircleX, theme.error),
            ToolState::Stopped => icon(IconName::Minus, theme.muted),
        };
        let (name, summary) = (tool.name.clone().into(), tool.summary.clone().into());
        div()
            .child(self.fold((index, key), icon, name, summary, theme, cx))
            .when(self.expanded.contains(&key), |row| {
                let detail = if tool.detail.is_empty() { "No details" } else { &tool.detail };
                row.child(
                    code(("detail", key), detail.to_owned(), theme, cx)
                        .ml(rems(0.9375))
                        .mt_1()
                        .max_h(rems(20.)),
                )
            })
            .into_any_element()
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
        Some(failure(error.into(), retry, theme).mb_3())
    }

    /// What Hermes does now, and for how long.
    fn activity(&self, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let is_offline = self.gateway.is_none();
        let activity = if is_offline {
            Some(match &self.problem {
                Some(problem) => format!("{problem} · Reconnecting…"),
                None => "Connecting…".into(),
            })
        } else if self.is_stopping {
            Some("Stopping".into())
        } else {
            self.transcript.activity(Preferences::of(cx).shows_steps)
        }?;
        let is_timed = !is_offline && self.transcript.lost.is_none();
        let elapsed = self.transcript.started_at.filter(|_| is_timed).map(|start| elapsed(now() - start));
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
                Status::Working => Some(loader(12., theme.accent).into_any_element()),
                Status::Idle | Status::Running => None,
            }))
            .child(div().min_w_0().truncate().child(activity))
            .children(elapsed.map(|elapsed| div().flex_none().child(elapsed)));
        Some(row.into_any_element())
    }

    /// The messages that wait for the current turn to end.
    fn queue(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let queued = &self.transcript.queued;
        let count = queued.len();
        if count == 0 {
            return None;
        }
        let is_paused = self.transcript.is_paused;
        let note = self.push_note.as_ref().map(|(note, _)| note.clone());
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .flex_none()
            .h(rems(1.5))
            .child(icon_slot().child(Icon::new(IconName::Inbox).xsmall()))
            .child(div().flex_none().child(if is_paused {
                format!("{count} queued, paused")
            } else {
                format!("{count} queued")
            }))
            .child(div().id("push-note").flex_1().min_w_0().truncate().when_some(note, |line, note| {
                line.text_color(theme.warning)
                    .child(note.clone())
                    .tooltip(move |window, cx| Tooltip::new(note.clone()).build(window, cx))
            }))
            .when(is_paused, |title| {
                title.child(
                    Button::new("resume-queue")
                        .xsmall()
                        .outline()
                        .label("Resume")
                        .disabled(!self.is_ready())
                        .on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx))),
                )
            });
        // The buttons are below each other, with an empty place where a row has none. A narrow tile has no space for that.
        let is_wide = rows_width("queue", window, cx) >= WIDE_QUEUE.to_pixels(window.rem_size());
        // They stay between two turns, when nothing can be pushed.
        let has_places = is_wide && queued.iter().any(|it| it.has_controls || self.is_pushing(it));
        // The next message can come under the pointer, and gets no click that was meant for the one before it.
        let next = self.next_to_push().map(|it| it.submission.clone());
        let look = next.map(|it| (Look::follow(format!("push-{it}").into(), window, cx), it));
        let rows = queued.iter().enumerate().map(|(index, message)| {
            let look = look.as_ref().filter(|it| it.1 == message.submission).map(|it| &it.0);
            let place = format!("{}/{count}", index + 1);
            // Once a message is gone, another one can come under the pointer.
            let cancel = Look::follow(format!("cancel-{}", message.submission).into(), window, cx);
            self.queued_message(place, message, (look, &cancel), has_places, theme, cx).into_any_element()
        });
        let rows = rows.collect::<Vec<_>>();
        let (list, least) = scrolling_rows("queue", rows, MOST_QUEUE, window, cx);
        // It gives way in a low tile, so that the message box stays.
        let card = div()
            .flex()
            .flex_col()
            .min_h(AROUND_QUEUE.to_pixels(window.rem_size()) + least)
            .p_1()
            .pr_3()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .text_xs();
        Some(card.text_color(theme.muted).child(title).child(list).into_any_element())
    }

    /// How high the queue is where it has all the space that it wants, with the space below it.
    fn queue_height(&self, window: &mut Window, cx: &mut Context<Self>) -> Pixels {
        if self.transcript.queued.is_empty() {
            return Pixels::ZERO;
        }
        let rem = window.rem_size();
        let rows = rows_height("queue", window, cx).min(MOST_QUEUE.to_pixels(rem));
        rows + (AROUND_QUEUE + rems(0.5)).to_pixels(rem)
    }

    /// A message of the queue. It gets an arrow if there is a `look` at that, and the button
    /// that cancels it always has one. If it `has_places` for the
    /// pencil and the arrow, they stay empty where it has none.
    fn queued_message(
        &self,
        place: String,
        message: &Queued,
        (look, cancel_look): (Option<&Entity<Look>>, &Entity<Look>),
        has_places: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let text = refs::summary(message.text());
        let is_long = text.chars().count() > SHORT_QUEUED || message.text().trim().contains('\n');
        let is_open = is_long && self.open_queued.contains(&message.submission);
        let text = if is_open { refs::readable(message.text()) } else { text };
        // What Hermes says is one line, as it is between the messages.
        let lines = if matches!(message.item, Item::Notice(_) | Item::News { .. }) { 1 } else { 2 };
        let submission = message.submission.clone();
        let id = message.id.clone();
        // The gateway can't be asked about a message that it doesn't have yet.
        let is_cancelling = id.as_ref().is_some_and(|id| self.cancelling.contains(id));
        // Once the running turn has it, Hermes can't take it back.
        let is_pushing = self.is_pushing(message);
        // While the user changes it, only that can happen to it.
        let is_edited = id.is_some() && self.edited_queued() == id.as_deref();
        let can_cancel = self.is_ready() && id.is_some() && !is_cancelling && !is_pushing && !is_edited;
        let edit = self.edit_queued_button(message, theme, cx);
        let push = if is_pushing {
            // It has the size of the button, so that the other one stays where it is.
            let sign = div().id(SharedString::from(format!("pushing-{submission}")));
            let sign = sign.flex().flex_none().size_5().items_center().justify_center();
            let sign = sign.child(loader(12., theme.accent)).on_click(|_, _, cx| cx.stop_propagation());
            let tooltip = "On its way into the running work";
            Some(sign.tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx)).into_any_element())
        } else {
            let why_not = message.why_not_pushed();
            id.clone().zip(look).map(|(id, look)| {
                let button = Button::new(SharedString::from(format!("push-{submission}")))
                    .xsmall()
                    .ghost()
                    // Without a color, it gets that of a button that can't be pressed.
                    .icon(push_icon().when(why_not.is_none(), |icon| icon.text_color(theme.muted)))
                    .tooltip(why_not.unwrap_or("Push it into the running work"))
                    .disabled(why_not.is_some() || !self.is_ready() || is_cancelling || is_edited)
                    .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        // The second click of a double click can meet the next message.
                        if click.click_count() == 1 {
                            this.push_queued(id.clone(), cx);
                        }
                    }));
                guard(div().child(button), look).into_any_element()
            })
        };
        let cancel = Button::new(SharedString::from(format!("cancel-{submission}")))
            .xsmall()
            .ghost()
            .icon(Icon::new(IconName::Close).text_color(theme.muted))
            .tooltip("Cancel this message")
            .disabled(!can_cancel)
            .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if let Some(id) = id.clone().filter(|_| click.click_count() == 1) {
                    this.cancel_queued(id, cx);
                }
            }));
        let cancel = guard(div().child(cancel), cancel_look);
        let text = div()
            .flex_1()
            .min_w_0()
            .text_color(theme.text)
            .when(!is_open, |text| text.line_clamp(lines).text_ellipsis())
            .child(SharedString::from(text));
        let icon = if is_open { IconName::ChevronDown } else { IconName::ChevronRight };
        let sign = is_long.then(|| Icon::new(icon).xsmall().mt(rems(0.3125)));
        let edit = edit.map(IntoElement::into_any_element);
        let buttons = [edit, push].into_iter().filter_map(|button| {
            button.or_else(|| has_places.then(|| div().flex_none().size_5().into_any_element()))
        });
        let buttons = div().flex().children(buttons).child(cancel);
        div()
            .id(SharedString::from(format!("queued-{submission}")))
            .flex()
            .flex_none()
            // In a narrow tile, the buttons go below the text, which would have no space beside them.
            .flex_wrap()
            .items_start()
            .gap_x_2()
            .px_1()
            .py_1()
            .rounded_sm()
            .hover(|style| style.bg(theme.hover))
            .when(is_long, |row| {
                row.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    if !this.open_queued.remove(&submission) {
                        this.open_queued.insert(submission.clone());
                    }
                    cx.notify();
                }))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(rems(7.))
                    .gap_2()
                    .child(div().flex_none().child(place))
                    .child(text),
            )
            .child(div().flex().flex_none().ml_auto().gap_2().children(sign).child(buttons))
    }

    fn prompt(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.transcript.prompts.first()?;
        let is_busy = self.answering.is_some() || !self.is_ready();
        let mut buttons = card_buttons();
        let (title, content, answers) = match &prompt.kind {
            PromptKind::Secret(secret) => {
                let command = match secret {
                    Secret::Sudo { command } if !command.is_empty() => Some(command.clone()),
                    _ => None,
                };
                let fields = self.fields.clone()?;
                let command = command.map(|it| code("command", visible(&it), theme, cx));
                let text = secret::text(secret);
                let content =
                    (text.is_some() || command.is_some()).then(|| div().children(text).children(command));
                (card_title(secret::title(secret)), content, div().child(fields))
            }
            PromptKind::Command { .. } => return self.command_card(prompt, theme, window, cx),
            PromptKind::Approval { command, description, facts } => {
                // To refuse comes last, and not between two ways to agree.
                let mut choices = prompt.choices.iter().collect::<Vec<_>>();
                choices.sort_by_key(|choice| *choice == "deny");
                // The next prompt has other ids, so that it gets no click that was meant for this one.
                let id = |choice: &str| SharedString::from(format!("{choice}-{}", prompt.id));
                for choice in choices {
                    let label = match choice.as_str() {
                        "once" => "Allow once",
                        "session" => "Allow in this chat",
                        "always" => "Always allow",
                        "deny" => "Deny",
                        other => other,
                    };
                    let tooltip = match choice.as_str() {
                        "session" => Some("Allows this, and later ones like it in this chat without asking"),
                        "always" => Some("Allows this, and later ones like it in all chats without asking"),
                        _ => None,
                    };
                    let (prompt, choice) = (prompt.clone(), choice.clone());
                    let button = card_button(id(&choice), label.to_owned())
                        .when_some(tooltip, |button, tooltip| button.tooltip(tooltip))
                        .disabled(is_busy);
                    let button = if choice == "once" { button.primary() } else { button.outline() };
                    buttons = buttons.child(button.on_click(cx.listener(move |this, _, _, cx| {
                        this.answer(&prompt, "approval.respond", json!({"choice": choice}), cx);
                    })));
                }
                let content = div()
                    .when(!description.is_empty(), |content| content.child(visible(description)))
                    .children(effect::rows(facts, theme))
                    .when(!command.is_empty(), |content| {
                        content.child(code("command", visible(command), theme, cx))
                    });
                (card_title("Hermes asks for permission"), Some(content), buttons)
            }
            PromptKind::Schedule { .. } => return self.schedule_card(prompt, theme, window, cx),
            PromptKind::Question { text, is_multiple } => {
                let is_multiple = *is_multiple;
                // The next question has other ids, so that it gets no click that was meant for this one.
                let id = |name: &str| SharedString::from(format!("{name}-{}", prompt.id));
                for (index, choice) in prompt.choices.iter().enumerate() {
                    let is_picked = self.picks.contains(&index);
                    let (prompt, answer) = (prompt.clone(), choice.clone());
                    let button =
                        card_button(id(&format!("choice-{index}")), choice.clone()).disabled(is_busy);
                    let button = if is_picked { button.primary() } else { button.outline() };
                    buttons = buttons.child(button.on_click(cx.listener(move |this, _, window, cx| {
                        if !is_multiple {
                            return this.answer_question(&prompt, answer.clone(), cx);
                        }
                        // The send button is for the answer from here on.
                        this.answer_instead(window, cx);
                        if !this.picks.remove(&index) {
                            this.picks.insert(index);
                        }
                        // More words can follow, and Enter sends it.
                        this.focus(window, cx);
                        cx.notify();
                    })));
                }
                let is_box_free = self.answer_box.is_open();
                let hint = match (is_multiple, prompt.choices.is_empty()) {
                    _ if self.is_changing_queued() => "What is in the box below changes a waiting message.",
                    _ if !is_box_free => "What is in the box below is a draft, and goes out as a message.",
                    (true, _) => "Pick one or more, or type your answer below, and then send.",
                    (false, false) => "Pick one, or type your answer below.",
                    (false, true) => "Type your answer below.",
                };
                let hint = div().max_w_full().text_xs().text_color(theme.muted).child(hint);
                let instead = (!is_box_free).then(|| {
                    card_button(id("answer-instead"), "Type your answer")
                        .outline()
                        .tooltip("What is in the box comes back once you have answered")
                        .disabled(is_busy)
                        .on_click(cx.listener(|this, _, window, cx| this.answer_instead(window, cx)))
                });
                let hint = card_buttons().child(hint);
                let text = selectable(id("question"), text.clone());
                let answers = card_parts()
                    .when(!prompt.choices.is_empty(), |answers| answers.child(buttons))
                    .child(hint.children(instead));
                (card_title("Hermes has a question"), Some(div().child(text)), answers)
            }
        };
        let (color, answers) = (theme.highlight, Some(answers));
        let asking = Asking { id: card_id(prompt), color, title, content, most: rems(20.), answers };
        Some(asking.draw(window, cx))
    }

    /// Says that Hermes lost a turn, and why new messages wait.
    fn lost_card(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lost = self.transcript.lost.clone()?;
        let id = SharedString::from(format!("lost-{}-{}", lost.id, lost.is_held));
        let (color, most) = (theme.highlight, rems(20.));
        if lost.is_held {
            // Hermes stops looking after a while, and doesn't say so.
            let title = card_title("Hermes may still work on the last answer");
            let text = "It can't tell yet. New messages wait until it can. If this stays, restart Hermes.";
            let content = Some(div().child(text));
            return Some(Asking { id, color, title, content, most, answers: None }.draw(window, cx));
        }
        // Hermes takes back what this turn asked.
        let is_asking = self.transcript.prompts.iter().any(|it| Some(it.generation) == lost.generation);
        let error = lost.error.clone();
        let button = card_button("dismiss-lost", "Dismiss")
            .primary()
            .disabled(self.is_dismissing || !self.is_ready())
            .on_click(cx.listener(move |this, _, _, cx| this.dismiss_lost(&lost, cx)));
        let title = card_title("Hermes may not have finished the last answer");
        let content = div()
            .child("It won't go on with it. New messages wait until you dismiss this.")
            .when(is_asking, |it| it.child("Answer the question first, or it is dismissed too."))
            .children(error.map(|error| div().text_xs().text_color(theme.error).child(error)));
        let (content, answers) = (Some(content), Some(card_buttons().child(button)));
        Some(Asking { id, color, title, content, most, answers }.draw(window, cx))
    }

    /// Hermes wants to be sure before it uses a model.
    fn model_question(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let question = self.model.question.clone()?;
        let title = card_title(format!("Use {}?", question.choice.model));
        let id = format!("model-{}-{}", question.choice.provider, question.choice.model).into();
        let (choice, token) = (question.choice, question.token);
        let answers = card_buttons()
            .child(card_button("use-model", "Use it").primary().on_click(cx.listener(
                move |this, _, _, cx| {
                    this.set_model(choice.clone(), Some(token.clone()), cx);
                },
            )))
            .child(card_button("keep-model", "Keep the old one").outline().on_click(cx.listener(
                |this, _, _, cx| {
                    this.model.question = None;
                    cx.notify();
                },
            )));
        let (content, answers) = (Some(div().child(question.text)), Some(answers));
        let (color, most) = (theme.highlight, rems(20.));
        Some(Asking { id, color, title, content, most, answers }.draw(window, cx))
    }

    fn model_button(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_changing = self.model.wanted.is_some() && !self.key.is_new() && !self.model.is_deferred;
        let mut name = String::new();
        let label = match self.model.wanted.as_ref().or(self.model.current.as_ref()) {
            Some(choice) => {
                let provider = match &self.catalog {
                    Some(catalog) => catalog.provider_name(&choice.provider),
                    None => choice.provider.clone(),
                };
                name = [choice.model.clone(), provider.clone()].join(" ").trim().to_owned();
                // Where there is little space, the model is what matters.
                let provider = (!provider.is_empty()).then(|| {
                    let provider = div().min_w_0().max_w(rems(8.75)).truncate().child(provider);
                    provider.flex_shrink(8.).text_color(theme.muted)
                });
                let model = div().min_w_0().max_w(rems(16.25)).truncate().child(choice.model.clone());
                div().flex().min_w_0().items_center().gap_2().child(model).children(provider)
            }
            None => div().text_color(theme.muted).child("Model"),
        };
        let is_later = self.model.is_deferred && self.model.wanted.is_some();
        let least = LEAST_MODEL.to_pixels(window.rem_size());
        // Then a sign stands for it, and the tooltip says the rest.
        let is_short = self.sizes.model.is_some_and(|width| width < least);
        let label = if is_short {
            if is_later {
                name.push_str(" from the next turn");
            }
            div().children((!is_changing).then(|| model_icon().small()))
        } else {
            label
        };
        let can_change = self.is_ready() && !is_changing;
        let button = Button::new("model").ghost().small().min_w_0().flex_shrink(1.).disabled(!can_change);
        let button = button.when(!name.is_empty(), |button| button.tooltip(name)).child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_1()
                .text_xs()
                .child(label)
                .when(is_later && !is_short, |it| {
                    it.child(div().min_w_0().truncate().text_color(theme.warning).child("from the next turn"))
                })
                .when(is_changing, |it| it.child(loader(12., theme.accent)))
                .when(!is_short, |it| {
                    it.child(Icon::new(IconName::ChevronDown).xsmall().flex_none().text_color(theme.muted))
                }),
        );
        let this = cx.weak_entity();
        let picker = self.picker.clone();
        Popover::new("models")
            .anchor(Anchor::BottomLeft)
            .trigger(button)
            .trigger_style(StyleRefinement::default().flex().min_w_0())
            .open(picker.is_some())
            .on_open_change(move |is_open, window, cx| {
                this.update(cx, |this, cx| {
                    if *is_open && this.picker.is_none() {
                        this.open_picker(window, cx);
                    } else if !*is_open {
                        this.picker = None;
                    }
                    cx.notify();
                })
                .ok();
            })
            .content(move |_, _, _| div().children(picker.clone()))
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
            self.work_line(share.work, theme, window, cx),
            self.kept_line(theme, cx),
            self.answer_line(theme),
            self.editing_line(theme, cx),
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
            .with_files(composer, theme, cx)
            .capture_action(cx.listener(|this, _: &Escape, window, cx| this.cancel_edit(window, cx)))
            .children(self.access_line(theme, cx))
            .children(extras);
        let send = self.send_button(cx);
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

    /// The buttons below the text that the user writes, without the one that sends it.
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
                    _ if is_question => "Send your answer (Enter)",
                    _ if is_changing => "Save the waiting message (Enter)",
                    _ => "Send (Enter)",
                })
                .disabled(is_empty || !self.is_ready() || is_changing && !self.can_save_queued())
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
        let scroller = MessageScroller::new("messages", scroller, move |index, _, cx| {
            chat.update(cx, |chat, cx| chat.entry(index, theme, cx))
        })
        .with_row_style(StyleRefinement::default().px_5().pb_0())
        .with_bottom_fade(theme.background);
        div().size_full().child(scroller)
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        self.update_fields(window, cx);
        self.update_answer_box(window, cx);
        self.restore_edit(window, cx);
        self.follow_queued_edit();
        self.asked = self.transcript.prompts.first().map(|prompt| Look::of(card_id(prompt), window, cx));
        self.follow_card(window, cx);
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
                let hint = if self.key.is_new() { "Write the first message" } else { "No messages yet" };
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
        let problems = [
            &self.queue_error,
            &self.attach_error,
            &self.model.error,
            &self.rewrite_error,
            &self.access_error,
        ];
        let problems = problems.into_iter().flatten().cloned();
        let problems = problems.map(|text| div().px_2().text_xs().text_color(theme.error).child(text));
        let takes_files = !self.answer_box.is_open() && !self.is_changing_queued();
        let cards = [
            self.failure(theme, cx).map(IntoElement::into_any_element),
            self.prompt(theme, window, cx),
            self.lost_card(theme, window, cx),
            self.unsent(theme, window, cx),
            self.model_question(theme, window, cx),
        ];
        let has_cards = cards.iter().any(Option::is_some);
        self.files_at.follow_cards(has_cards, Instant::now());
        let queue = self.queue(theme, window, cx);
        let question = self.transcript.prompts.first().map(card_id);
        let wants = Wants {
            has_cards,
            question: question.map_or(Pixels::ZERO, |id| least_height(&id, window, cx)),
            has_access: self.has_computer(),
            work: self.background.list_height().to_pixels(window.rem_size()),
        };
        let share = self.sizes.share(wants, window.rem_size());
        if self.rows != share.rows {
            self.rows = share.rows;
            self.composer.update(cx, |composer, cx| composer.set_auto_grow(1, share.rows, cx));
        }
        let queue_height = self.queue_height(window, cx);
        let limits = (!share.is_tight).then(|| self.limits_line(wants, queue_height, theme, window, cx));
        let below = [self.activity(theme, cx), self.todo_line(wants, queue_height, theme, window, cx), queue];
        let extras = self.extras(share, theme, window, cx);
        let has_extras = extras.is_some();
        let (above, extras) = match share.is_tight {
            true => {
                // As wide as in the message box, so that it is as high there.
                let place = |it: AnyElement| div().px(rems(0.5)).mx(px(1.)).child(it).into_any_element();
                let tools = place(self.tools(theme, window, cx).into_any_element());
                (vec![extras.map(place), Some(tools)], None)
            }
            false => (Vec::new(), extras),
        };
        let cards = cards.into_iter().chain(below).chain(above).flatten().collect();
        let cards = card_area(cards, window, cx);
        div()
            .on_children_prepainted(self.follow_tile(cx))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .drag_over::<ExternalPaths>(move |style, _, _, _| match takes_files {
                true => style.bg(theme.accent.opacity(0.12)),
                false => style,
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.attach_paths(paths.paths().to_vec(), cx);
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
                                .child(self.composer(extras, share.is_tight, theme, window, cx)),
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
                let profile = self.message["profile"].as_str().unwrap_or_default().to_owned();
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
        self.message["text"] = with_references(&references, text).into();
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

/// Draws a part of a reply.
pub fn reply_text(state: &Entity<TextViewState>, colors: &Colors, theme: Theme, cx: &gpui::App) -> TextView {
    TextView::new(state)
        .style(theme.markdown(theme.text).with_code_block(code_block_with_button()))
        .shared_code_block_highlighter(colors.painter(cx))
        .code_block_actions(|block, _, _| code_block_button(Clipboard::new("copy").value(block.code())))
}

impl Reply {
    /// Shows another text, with the files that it names.
    fn update(&mut self, text: &str, is_open: bool, cx: &mut Context<ChatView>) {
        self.set(refs::split_reply(text, is_open), cx);
    }

    /// Shows other parts. What is drawn already keeps its state, so that nothing flickers.
    pub fn set<V: 'static>(&mut self, new: Vec<Part>, cx: &mut Context<V>) {
        let mut parts = Vec::new();
        for part in new {
            match part {
                Part::Text(text) => {
                    parts.extend(refs::split_blocks(&text).into_iter().map(|it| Part::Text(it.to_owned())))
                }
                file => parts.push(file),
            }
        }
        let old = std::mem::take(&mut self.parts);
        let mut heights = self.heights.borrow_mut();
        heights.resize(parts.len());
        let parts = parts.into_iter().enumerate().map(|(index, part)| match (part, old.get(index)) {
            (Part::Text(text), Some(ReplyPart::Text { text: old, state, colors })) => {
                if text != *old {
                    state.update(cx, |state, cx| state.set_text(&text, cx));
                    heights.forget(index);
                }
                ReplyPart::Text { text, state: state.clone(), colors: colors.clone() }
            }
            (part, _) => {
                heights.forget(index);
                match part {
                    Part::Text(text) => {
                        let state = cx.new(|cx| TextViewState::markdown(&text, cx));
                        // Long code is formatted in the background, and then has another height.
                        cx.observe(&state, |_, _, cx| cx.notify()).detach();
                        let colors = Rc::new(Colors::new(&state));
                        ReplyPart::Text { text, state, colors }
                    }
                    Part::File(path) => ReplyPart::File(path),
                    Part::Remote(url) => ReplyPart::Remote(url),
                }
            }
        });
        self.parts = parts.collect::<Vec<_>>().into();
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

async fn read_chat(
    gateway: &Arc<Gateway>,
    resume: Value,
    page: Value,
    mut since: Value,
    heard: Heard,
) -> Result<Opened> {
    let profile = resume["profile"].clone();
    // The chat may be left, or end what it had, before the answer comes.
    let _asking = Subscription::ask(gateway, &resume["session_id"], &profile);
    // Both have to end even if one fails, since the first one subscribes.
    let (snapshot, page) = futures::join!(gateway.call("session.resume", resume), read_page(gateway, page));
    let snapshot = snapshot?;
    let subscription = Subscription::new(gateway, &snapshot, &profile);
    let page = page?;
    let mut last_seq = snapshot["last_sequence"].as_u64().unwrap_or(0);
    let (mut events, mut missed) = (Vec::new(), Vec::new());
    let parse = |answer: Value| answer["events"].as_array().into_iter().flatten().map(Event::parse).collect();
    if snapshot["running"].as_bool().unwrap_or(false) {
        since["replay_epoch"] = snapshot["replay_epoch"].clone();
        // Without them, the text that is being written shows up when its turn ends.
        if let Ok(replay) = gateway.call("session.events.since", since.clone()).await {
            events = parse(replay);
            last_seq = events.iter().map(|event| event.seq).fold(last_seq, u64::max);
        }
    }
    // The results of tasks in the background are only among the events. Hermes gives none at all if it doesn't
    // have all of them any more, so only those are asked for that are new here.
    if let Some((epoch, seq)) = heard
        && events.is_empty()
        && snapshot["replay_epoch"] == epoch.as_str()
        && seq < last_seq
    {
        since["replay_epoch"] = epoch.into();
        since["last_sequence"] = seq.into();
        missed = gateway.call("session.events.since", since).await.map(parse).unwrap_or_default();
    }
    Ok(Opened { snapshot, subscription, page, events, missed, last_seq })
}

/// Makes a chat, in a project if it has one.
async fn create(gateway: &Gateway, mut params: Value, home: Option<Home>) -> Result<Value> {
    if let Some(home) = &home {
        params["project_id"] = home.id.as_str().into();
        if let Some(folder) = &home.folder {
            params["cwd"] = folder.as_str().into();
            params["cwd_explicit"] = true.into();
        }
    }
    loop {
        let error = match gateway.call("session.create", params.clone()).await {
            Ok(snapshot) => return Ok(snapshot),
            Err(error) => error,
        };
        let (Some(home), Some(refusal)) = (&home, error.downcast_ref::<Refusal>()) else {
            return Err(error);
        };
        if refusal.data["reason"] == "invalid_project" {
            bail!("Hermes doesn't have the project {} any more.", home.name);
        }
        let field = refusal.data["field"].as_str().unwrap_or_default();
        match (field.strip_prefix("params.").unwrap_or(field), &home.folder) {
            ("cwd", Some(folder)) => bail!("The machine doesn't have the folder {folder} of this project."),
            // An older Hermes doesn't know these, and finds the project by the folder.
            (field @ ("project_id" | "cwd_explicit"), Some(_)) if params.get(field).is_some() => {
                params.as_object_mut().map(|params| params.remove(field));
            }
            _ => return Err(error),
        }
    }
}

/// Changes the chat itself. There is no answer if it has changed in a way that this app didn't know of. It
/// does now, and can try again.
async fn try_mutate(
    this: &WeakEntity<ChatView>,
    gateway: &Gateway,
    operation: &str,
    payload: Value,
    cx: &mut gpui::AsyncApp,
) -> Result<Option<Value>> {
    let params = this.read_with(cx, |this, _| {
        this.params(json!({
            "request_id": uuid::Uuid::new_v4().to_string(),
            "expected_revision": this.model.revision,
            "expected_generation": this.model.generation,
            "operation": operation,
            "payload": payload,
        }))
    })?;
    match mutate(gateway, params).await? {
        Ok(answer) => Ok(Some(answer)),
        Err(fences) => {
            this.update(cx, |this, _| this.model.fence(&fences))?;
            Ok(None)
        }
    }
}

/// The same, but what the chat has to be is in `params`. If it is something else, Hermes says what it is.
async fn mutate(gateway: &Gateway, params: Value) -> Result<Result<Value, Value>> {
    let error = match gateway.call("session.mutate", params).await {
        Ok(answer) => return Ok(Ok(answer)),
        Err(error) => error,
    };
    match error.downcast_ref::<Refusal>() {
        Some(it) if matches!(it.message.as_str(), "revision_conflict" | "stale_generation") => {
            Ok(Err(it.data.clone()))
        }
        _ => Err(error),
    }
}

async fn read_page(gateway: &Gateway, params: Value) -> Result<Page> {
    let mut answer = gateway.call("session.transcript", params).await?;
    let rows = match answer["rows"].take() {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    };
    Ok(Page { rows, older: answer["next_cursor"].as_str().map(str::to_owned) })
}

/// A file that goes with the next message.
pub fn chip(icon: impl IntoElement, name: SharedString, size: Option<SharedString>, theme: Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .max_w(rems(16.25))
        .p_1()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_xs()
        .child(icon)
        .child(div().min_w_0().truncate().child(name))
        .children(size.map(|size| div().flex_none().text_color(theme.muted).child(size)))
}

pub fn remove(id: impl Into<gpui::ElementId>) -> Button {
    Button::new(id).ghost().xsmall().icon(IconName::Close).tooltip("Remove")
}

/// Whether an entry is a thought or a tool call. They are drawn as lines that can be unfolded, or not at all.
fn is_step(item: &Item) -> bool {
    matches!(item, Item::Tool(_) | Item::Thinking(_))
}

/// The centered column that everything in the chat keeps to.
pub fn column() -> Div {
    div().w_full().max_w(rems(57.)).mx_auto()
}

pub fn failure(error: SharedString, retry: Button, theme: Theme) -> Div {
    card(theme.error)
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        // In a narrow tile, the button is below the text.
        .child(div().flex_1().flex_basis(rems(10.)).min_w_0().text_color(theme.error).child(error))
        .child(retry)
}

pub fn card(color: Hsla) -> Div {
    div().p_3().rounded_md().border_1().border_color(color.opacity(0.5)).bg(color.opacity(0.08))
}

/// Says what became of a message that Hermes may not have.
pub struct UnsentCard {
    /// It names the message.
    pub id: SharedString,
    pub title: &'static str,
    pub why: Option<SharedString>,
    /// What the user can do about it.
    pub about: &'static str,
    /// The names of its files.
    pub files: String,
    pub text: String,
    pub buttons: Vec<Button>,
}

impl UnsentCard {
    pub fn draw(self, theme: Theme, window: &mut Window, cx: &mut App) -> AnyElement {
        let Self { id, title, why, about, files, text, buttons } = self;
        let content = div()
            .child(about)
            .when(!files.is_empty(), |it| it.child(div().text_xs().text_color(theme.muted).child(files)))
            .when(!text.is_empty(), |it| it.child(selectable("unsent", text)))
            // It can be a code that says nothing to the user, so it comes last.
            .children(why.map(|why| div().text_color(theme.error).child(why)));
        let (content, answers) = (Some(content), Some(card_buttons().children(buttons)));
        let (title, color) = (card_title(title), theme.highlight);
        Asking { id, color, title, content, most: rems(15.), answers }.draw(window, cx)
    }
}

/// Text as it is, in a box.
pub fn code(id: impl Into<gpui::ElementId>, text: String, theme: Theme, cx: &gpui::App) -> Stateful<Div> {
    let id = id.into();
    div()
        .id((id.clone(), "box"))
        .p_2()
        .rounded_sm()
        .bg(theme.raised)
        .overflow_y_scroll()
        .font_family(cx.theme().mono_font_family.clone())
        .text_xs()
        .child(selectable(id, text))
}

pub fn user_message(
    files: Vec<AnyElement>,
    text: Option<SelectableText>,
    buttons: Option<Div>,
    theme: Theme,
) -> impl IntoElement {
    let bubble = text
        .map(|text| div().min_w_0().max_w(rems(45.)).px_3().py_2().rounded_md().bg(theme.raised).child(text));
    let buttons = buttons.map(|it| it.invisible().group_hover("question", |style| style.visible()));
    // The buttons have their place even if they aren't there, or the text would move when they come. A row
    // of its own keeps the text from being cut off in a narrow tile.
    let place = div().flex_1().min_w(rems(3.5)).flex().justify_end().items_center().pr_1().children(buttons);
    let bubble = bubble.map(|bubble| div().group("question").flex().w_full().child(place).child(bubble));
    div().flex().flex_col().items_end().gap_2().children(files).children(bubble)
}

pub fn elapsed(seconds: f64) -> String {
    let seconds = seconds.max(0.) as u64;
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m {seconds:02}s"),
        (hours, minutes, _) => format!("{hours}h {minutes:02}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Attachment, Change, Edit, PushFailure, Returned, edits, elapsed};
    use crate::{
        gateway::Refusal,
        transcript::{Event, Transcript},
    };
    use anyhow::anyhow;
    use serde_json::{Value, json};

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
            let changes = chat.send("one", "one".into(), 1.);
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
    fn a_message_that_was_not_pushed_is_never_lost_or_sent_twice() {
        let refused = |code, message: &str| {
            PushFailure::of(&Refusal { code, message: message.into(), data: Value::Null }.into())
        };
        assert_eq!(refused(4001, "steer_unavailable"), PushFailure::Waits);
        assert_eq!(refused(4001, "session_idle"), PushFailure::Waits);
        assert_eq!(refused(4001, "admission_started"), PushFailure::Started);
        assert_eq!(refused(4001, "unsupported_control"), PushFailure::Refused);
        // It may have happened, so the app looks.
        assert_eq!(refused(5010, "storage_unavailable"), PushFailure::Unsure);
        assert_eq!(PushFailure::of(&anyhow!("The connection is lost.")), PushFailure::Unsure);
    }

    #[test]
    fn a_message_that_the_user_changed_is_another_one() {
        let file = |name: &str| Attachment::new(name.into(), b"a".to_vec(), None).unwrap();
        let (one, two) = (file("a.txt"), file("a.txt"));
        let (files, text) = (vec![one.key.clone()], "Hi".to_owned());
        let returned = Returned { submission: "s".into(), text, files, kept: Vec::new(), is_stored: true };
        assert!(returned.is_same("Hi", std::slice::from_ref(&one), &[]));
        assert!(!returned.is_same("Hi you", std::slice::from_ref(&one), &[]));
        for files in [vec![], vec![two.clone()], vec![one, two]] {
            assert!(!returned.is_same("Hi", &files, &[]));
        }
    }

    #[test]
    fn elapsed_time_is_short() {
        assert_eq!([-1., 59.9, 61., 7260.].map(elapsed), ["0s", "59s", "1m 01s", "2h 01m"]);
    }
}
