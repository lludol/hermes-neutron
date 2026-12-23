//! The files of a group's messages. Hermes hands them out by the message that they are in, and not by a path.

use super::log::RoomFile;
use crate::{
    chat::ChatKey,
    files::{file_box, new_download, safe_name},
    gateway::Gateway,
    picture::Picture,
    refs, store,
    theme::{Theme, loader},
};
use anyhow::{Context as _, Result};
use base64::{Engine, prelude::BASE64_STANDARD};
use gpui::{AnyElement, Context, Render, SharedString, Window, div, img, prelude::*};
use gpui_kit::component::{Sizable, button::Button};
use serde_json::json;
use std::{collections::HashMap, fs, path::PathBuf, sync::Arc};

/// Larger images are only shown when the user opens them.
const MAX_IMAGE: usize = 25 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Message,
    Program,
    Downloads,
}

enum Fetched {
    Picture(Picture),
    Copy(PathBuf),
    Saved(PathBuf),
}

#[derive(Default)]
struct Known {
    picture: Option<Picture>,
    saved: Option<PathBuf>,
    is_busy: bool,
    was_asked: bool,
    error: Option<SharedString>,
}

/// It is only a store that the room draws from.
pub struct RoomFiles {
    room: ChatKey,
    gateway: Option<Arc<Gateway>>,
    files: HashMap<String, Known>,
}

impl Render for RoomFiles {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl RoomFiles {
    pub fn new(room: ChatKey, cx: &mut Context<Self>) -> Self {
        // The window keeps the pixels of images until it is told otherwise.
        cx.on_release(|this, cx| {
            for picture in this.files.drain().filter_map(|(_, file)| file.picture) {
                cx.drop_image(picture.image, None);
            }
        })
        .detach();
        Self { room, gateway: None, files: HashMap::new() }
    }

    pub fn set_gateway(&mut self, gateway: Option<Arc<Gateway>>) {
        self.gateway = gateway;
        // What failed may work now.
        self.files.retain(|_, file| file.error.is_none() && !file.is_busy);
    }

    fn fetch(&mut self, file: &RoomFile, target: Target, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        let known = self.files.entry(file.id.clone()).or_default();
        if known.is_busy {
            return;
        }
        (known.is_busy, known.was_asked, known.error) = (true, true, None);
        let params = json!({
            "profile": self.room.profile, "room_id": self.room.id, "event_id": file.event,
            "attachment_id": file.id,
        });
        let (id, name) = (file.id.clone(), file.name.to_string());
        cx.spawn(async move |this, cx| {
            let result = match gateway.transfer("groups.attachment.download", params).await {
                Ok(answer) => {
                    let folder = id.clone();
                    let take = async move {
                        let data = answer["data_base64"].as_str().unwrap_or_default();
                        take(&BASE64_STANDARD.decode(data)?, target, &folder, &name)
                    };
                    cx.background_spawn(take).await
                }
                Err(error) => Err(anyhow::anyhow!(crate::groups::reason(&error))),
            };
            this.update(cx, |this, cx| {
                let known = this.files.entry(id).or_default();
                known.is_busy = false;
                match result {
                    Ok(Fetched::Picture(picture)) => known.picture = Some(picture),
                    Ok(Fetched::Copy(path)) => cx.open_with_system(&path),
                    Ok(Fetched::Saved(path)) => known.saved = Some(path),
                    Err(error) => known.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn element(&mut self, file: &RoomFile, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let is_wanted = file.is_image && file.size <= MAX_IMAGE && self.gateway.is_some();
        if is_wanted && !self.files.get(&file.id).is_some_and(|known| known.was_asked) {
            self.fetch(file, Target::Message, cx);
        }
        let known = self.files.entry(file.id.clone()).or_default();
        let id = SharedString::from(format!("{}-{}", file.event, file.id));
        let act = |target| {
            let file = file.clone();
            cx.listener(move |this, _, _, cx| this.fetch(&file, target, cx))
        };
        if let Some(picture) = &known.picture {
            let size = picture.size;
            let image = img(picture.image.clone()).w(size.width).h(size.height).rounded_md();
            let image =
                div().id(id).w(size.width).max_w_full().overflow_hidden().cursor_pointer().child(image);
            return image.on_click(act(Target::Program)).into_any_element();
        }
        let button = |name: &str, label: &'static str| {
            Button::new(SharedString::from(format!("{name}-{id}"))).xsmall().outline().label(label)
        };
        let buttons = div().flex().flex_none().gap_2();
        let buttons = if known.is_busy {
            buttons.child(loader(12., theme.accent))
        } else {
            let open =
                refs::can_open(&file.name).then(|| button("open", "Open").on_click(act(Target::Program)));
            buttons.children(open).child(match known.saved.clone() {
                Some(saved) => button("reveal", "Show in folder")
                    .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&saved))),
                None => button("save", "Save").on_click(act(Target::Downloads)),
            })
        };
        let note = match (&known.error, &known.saved) {
            (Some(error), _) => Some((error.clone(), theme.error)),
            (None, Some(_)) => Some(("Saved in your downloads".into(), theme.success)),
            (None, None) => None,
        };
        file_box(id, file.is_image, file.name.clone(), note, buttons, theme).into_any_element()
    }
}

/// Puts what was fetched where it belongs.
fn take(bytes: &[u8], target: Target, id: &str, name: &str) -> Result<Fetched> {
    match target {
        Target::Message => Picture::decode(bytes).map(Fetched::Picture),
        Target::Program => {
            // The id comes from Hermes, so it is made safe as a name too.
            let folder = store::copies_folder()?.join(safe_name(id));
            store::create_private_folder(&folder)?;
            let path = folder.join(safe_name(name));
            fs::write(&path, bytes).with_context(|| format!("Can't write to {}", folder.display()))?;
            Ok(Fetched::Copy(path))
        }
        Target::Downloads => {
            let path = new_download(name)?;
            let written = fs::write(&path, bytes);
            if written.is_err() {
                // Half a file is worse than none.
                fs::remove_file(&path).ok();
            }
            written?;
            Ok(Fetched::Saved(path))
        }
    }
}
