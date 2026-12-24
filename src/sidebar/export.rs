//! "Save as file…": Hermes writes a chat as Markdown, and the app puts it where the user says.

use super::{Sidebar, notice_box, reason};
use crate::{
    chat::{ChatKey, ChatRef},
    files::{Fetched, Target, Transfer, store_file},
    gateway::{Gateway, Refusal},
    theme::{Theme, loader, title_tooltip},
};
use anyhow::{Context as _, Result, anyhow};
use gpui::{Context, Div, SharedString, Task, WeakEntity, div, prelude::*};
use gpui_kit::component::{
    Sizable,
    button::{Button, ButtonVariants},
    menu::{PopupMenu, PopupMenuItem},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const METHOD: &str = "session.export";

/// The longest name in bytes, without its ending. Some file systems take little more than this.
const MAX_NAME: usize = 120;

#[derive(Default)]
pub(super) struct Exports {
    /// The connected machines whose Hermes can do it.
    machines: HashSet<SharedString>,
    /// The chats that are asked about, or saved now.
    running: HashMap<ChatKey, Running>,
    /// What came of the last one.
    done: Option<Done>,
}

struct Running {
    title: SharedString,
    transfer: Transfer,
    /// Whether the user has chosen the place, so that there is something to show.
    is_saving: bool,
    _task: Task<()>,
}

enum Done {
    Saved(PathBuf),
    Failed(SharedString),
}

/// Adds the way to save a chat, if its Hermes can.
pub(super) fn add_item(
    menu: PopupMenu,
    sidebar: &WeakEntity<Sidebar>,
    chat: &ChatRef,
    is_leaving: bool,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let state = sidebar.read_with(cx, |this, _| {
        let can = this.exports.machines.contains(&chat.key.machine) && !chat.key.id.is_empty();
        can.then(|| this.exports.running.contains_key(&chat.key))
    });
    let Ok(Some(is_running)) = state else { return menu };
    let label = if is_running { "Saving…" } else { "Save as file…" };
    let (sidebar, chat) = (sidebar.clone(), chat.clone());
    let item = PopupMenuItem::new(label).disabled(is_running || is_leaving).on_click(move |_, _, cx| {
        sidebar.update(cx, |this, cx| this.export(chat.clone(), cx)).ok();
    });
    menu.item(item)
}

impl Sidebar {
    /// Finds out whether the Hermes of a new connection can save chats.
    pub(super) fn ask_for_export(
        &mut self,
        id: &SharedString,
        gateway: Option<Arc<Gateway>>,
        cx: &mut Context<Self>,
    ) {
        self.exports.machines.remove(id);
        let Some(gateway) = gateway else { return };
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            // No chat has this name, so nothing is done. Only an older Hermes doesn't know the call.
            let answer = gateway.call(METHOD, json!({"session_id": ""})).await;
            let is_known = answer.map_or_else(
                |error| error.downcast_ref::<Refusal>().is_some_and(|it| !it.is_unknown_method()),
                |_| true,
            );
            this.update(cx, |this, cx| {
                let is_current = this.source(&id).and_then(|source| source.gateway.as_ref());
                if is_known && is_current.is_some_and(|it| Arc::ptr_eq(it, &gateway)) {
                    this.exports.machines.insert(id);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Asks where the chat goes, and saves it there.
    fn export(&mut self, chat: ChatRef, cx: &mut Context<Self>) {
        if self.exports.running.contains_key(&chat.key) {
            return;
        }
        let (key, title, transfer) = (chat.key.clone(), chat.title.clone(), Transfer::new());
        let name = file_name(&title);
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let dialog = cx.prompt_for_new_path(&folder, Some(&name));
        let task = cx.spawn({
            let transfer = transfer.clone();
            async move |this, cx| {
                let place = match dialog.await {
                    Ok(Ok(Some(path))) => Some(path),
                    // The user closed it.
                    Ok(Ok(None)) => {
                        this.update(cx, |this, _| this.exports.running.remove(&chat.key)).ok();
                        return;
                    }
                    // There is none, so it goes where downloads go.
                    _ => None,
                };
                let asked = this.update(cx, |this, cx| {
                    if let Some(running) = this.exports.running.get_mut(&chat.key) {
                        running.is_saving = true;
                    }
                    cx.notify();
                    this.source(&chat.key.machine).and_then(|source| source.gateway.clone())
                });
                let Ok(gateway) = asked else { return };
                let result = async {
                    let gateway = gateway.context("There is no connection to Hermes. Try it again.")?;
                    let content = fetch(&gateway, &chat.key).await?;
                    cx.background_spawn(async move { save(place, &name, &content, &transfer) }).await
                }
                .await;
                this.update(cx, |this, cx| {
                    this.exports.running.remove(&chat.key);
                    this.exports.done = Some(match result {
                        Ok(path) => Done::Saved(path),
                        Err(error) => Done::Failed(
                            format!("Couldn't save “{}”. {}", chat.title, problem(&error)).into(),
                        ),
                    });
                    cx.notify();
                })
                .ok();
            }
        });
        self.exports.done = None;
        self.exports.running.insert(key, Running { title, transfer, is_saving: false, _task: task });
        cx.notify();
    }

    fn cancel_export(&mut self, key: &ChatKey, cx: &mut Context<Self>) {
        if let Some(running) = self.exports.running.remove(key) {
            running.transfer.cancel();
            running.transfer.clean_up();
            cx.notify();
        }
    }

    /// What is below the list while a chat is saved, and after it.
    pub(super) fn export_notices(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        let button = |id: SharedString, label: &'static str| Button::new(id).small().label(label);
        let mut notices = Vec::new();
        for (key, running) in self.exports.running.iter().filter(|(_, it)| it.is_saving) {
            let text: SharedString = format!("Saving “{}”…", running.title).into();
            let line =
                div().id("saving").min_w_0().truncate().child(text.clone()).tooltip(title_tooltip(text));
            let line = div().flex().items_center().gap_2().child(loader(12., theme.accent)).child(line);
            let id = format!("cancel-export-{}-{}-{}", key.machine, key.profile, key.id);
            let key = key.clone();
            let cancel = button(id.into(), "Cancel")
                .ghost()
                .on_click(cx.listener(move |this, _, _, cx| this.cancel_export(&key, cx)));
            notices.push(notice_box(theme, line, vec![cancel]));
        }
        let Some(done) = &self.exports.done else { return notices };
        let close = button("close-export".into(), "OK").outline().on_click(cx.listener(|this, _, _, cx| {
            this.exports.done = None;
            cx.notify();
        }));
        notices.push(match done {
            Done::Failed(text) => {
                let text = div().line_clamp(4).text_ellipsis().text_color(theme.error).child(text.clone());
                notice_box(theme, text, vec![close])
            }
            Done::Saved(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let name = div()
                    .id("saved")
                    .truncate()
                    .text_color(theme.success)
                    .child(SharedString::from(format!("Saved “{name}”")))
                    .tooltip(title_tooltip(path.display().to_string().into()));
                let hidden =
                    "Hermes hid the keys and passwords that it recognized. Others may still be in it.";
                let text =
                    div().flex().flex_col().child(name).child(div().text_color(theme.muted).child(hidden));
                let path = path.clone();
                let show = button("show-export".into(), "Show in folder")
                    .outline()
                    .on_click(move |_, _, cx| cx.reveal_path(&path));
                notice_box(theme, text, vec![close, show])
            }
        });
        notices
    }
}

/// The chat as Markdown, without the secrets that Hermes finds in it.
async fn fetch(gateway: &Gateway, key: &ChatKey) -> Result<String> {
    let params = json!({
        "session_id": key.id.as_ref(),
        "profile": key.profile.as_ref(),
        "format": "md",
        "redact": true,
    });
    // Its name for the file isn't used, since it isn't the title and could be a path.
    let mut answer = gateway.transfer(METHOD, params).await?;
    match answer["content"].take() {
        Value::String(content) => Ok(content),
        _ => Err(anyhow!("Hermes sent no text.")),
    }
}

/// Writes the file under another name first, so that no half of one is ever there. The dialog has asked already
/// if something is at the place that the user chose.
fn save(place: Option<PathBuf>, name: &str, content: &str, transfer: &Transfer) -> Result<PathBuf> {
    let write = |part: &Path| {
        let length = Some(content.len() as u64);
        transfer.copy(length, &mut content.as_bytes(), &mut transfer.open(part)?)
    };
    let Some(path) = place else {
        return match store_file(Target::Downloads, "", name, transfer, write)? {
            Fetched::Saved(path) => Ok(path),
            _ => Err(anyhow!("The file wasn't saved.")),
        };
    };
    let folder = path.parent().context("This is no place for a file.")?;
    let part = folder.join(format!(".hermes-{}.part", uuid::Uuid::new_v4()));
    transfer.run(part, write, |part| {
        fs::rename(part, &path).with_context(|| format!("Can't write to {}", path.display()))
    })?;
    Ok(path)
}

fn problem(error: &anyhow::Error) -> String {
    match error.downcast_ref::<Refusal>() {
        Some(refusal) => match refusal.message.as_str() {
            _ if refusal.is_unknown_method() => "Its Hermes is too old for this.".into(),
            "export_too_large" => "The chat is too long for Hermes to save.".into(),
            "not_found" => "Hermes doesn't have this chat any more.".into(),
            "permission_denied" => "This login isn't allowed to save chats.".into(),
            other => reason(other),
        },
        None => error.to_string(),
    }
}

/// A name for the file of a chat that every file system takes.
fn file_name(title: &str) -> String {
    // Signs that turn the direction of text, or can't be seen, could make a name look like another one.
    let is_unseen = |it| matches!(it, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let spaced: String = title
        .chars()
        .filter(|it| !is_unseen(*it))
        .map(|it| if it.is_control() || "/\\<>:\"|?*".contains(it) { ' ' } else { it })
        .collect();
    let mut name = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    name.truncate(name.floor_char_boundary(MAX_NAME));
    let name = name.trim_start_matches(['.', ' ']).trim_end_matches(['.', ' ']);
    // Windows keeps these names for devices, with any ending.
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let is_device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|it: char| it.is_ascii_digit()));
    match name {
        "" => "Chat.md".into(),
        _ if is_device => format!("Chat {name}.md"),
        _ => format!("{name}.md"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_on_any_system() {
        let names = [
            "Book the train to Lisbon",
            "Fix a/b: \"c\"?  <d>|e*f\\g",
            "../../.ssh/authorized_keys",
            "  .hidden.  ",
            "two\nlines\tand\u{0}more",
            "safe\u{202e}txt.exe",
            "",
            "...",
            "con",
            "LPT1.notes",
            "Compare bikes",
        ]
        .map(file_name);
        let expected = [
            "Book the train to Lisbon.md",
            "Fix a b c d e f g.md",
            "ssh authorized_keys.md",
            "hidden.md",
            "two lines and more.md",
            "safetxt.exe.md",
            "Chat.md",
            "Chat.md",
            "Chat con.md",
            "Chat LPT1.notes.md",
            "Compare bikes.md",
        ];
        assert_eq!(names, expected);
    }

    #[test]
    fn a_long_name_is_cut_between_letters() {
        let name = file_name(&"ü".repeat(200));
        assert_eq!(name, format!("{}.md", "ü".repeat(MAX_NAME / 2)));
    }

    #[test]
    fn says_why_it_did_not_work() {
        let refused = |message: &str| {
            let refusal = Refusal { code: 4001, message: message.into(), data: Value::Null };
            problem(&refusal.into())
        };
        assert_eq!(refused("export_too_large"), "The chat is too long for Hermes to save.");
        assert_eq!(refused("not_found"), "Hermes doesn't have this chat any more.");
        assert_eq!(refused("permission_denied"), "This login isn't allowed to save chats.");
        assert_eq!(refused("storage_unavailable"), "Hermes says: storage_unavailable");
        assert_eq!(problem(&anyhow!("Hermes doesn't answer.")), "Hermes doesn't answer.");
    }

    fn folder() -> PathBuf {
        let folder = std::env::temp_dir().join(format!("hermes-neutron-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&folder).unwrap();
        folder
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        entries.map(|it| it.unwrap().file_name().into_string().unwrap()).collect()
    }

    #[test]
    fn only_a_whole_file_is_at_the_chosen_place() {
        let folder = folder();
        let path = folder.join("chat.md");
        fs::write(&path, "old").unwrap();
        // Cancelled, what was there stays, and nothing else.
        let cancelled = Transfer::new();
        cancelled.cancel();
        assert!(save(Some(path.clone()), "chat.md", "new", &cancelled).is_err());
        assert_eq!(
            (fs::read_to_string(&path).unwrap(), names(&folder)),
            ("old".into(), vec!["chat.md".into()])
        );

        assert_eq!(save(Some(path.clone()), "chat.md", "new", &Transfer::new()).unwrap(), path);
        assert_eq!(
            (fs::read_to_string(&path).unwrap(), names(&folder)),
            ("new".into(), vec!["chat.md".into()])
        );

        let missing = folder.join("no such folder").join("chat.md");
        let error = save(Some(missing), "chat.md", "new", &Transfer::new()).unwrap_err();
        assert!(error.to_string().starts_with("Can't write to "), "{error}");
        fs::remove_dir_all(folder).unwrap();
    }
}
