//! How the agents look, for all parts of the app that name one.

use super::{AgentKey, profile_of};
use crate::{
    ids::ProfileId,
    theme::{self, Theme, profile_hue},
};
use gpui::{App, Div, Global, Hsla, Rems, RenderImage, SharedString};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Default)]
pub struct Face {
    pub name: SharedString,
    pub photo: Option<Arc<RenderImage>>,
}

impl PartialEq for Face {
    fn eq(&self, other: &Self) -> bool {
        let is_same_photo = match (&self.photo, &other.photo) {
            (Some(one), Some(other)) => Arc::ptr_eq(one, other),
            (one, other) => one.is_none() && other.is_none(),
        };
        self.name == other.name && is_same_photo
    }
}

/// The agents that are known now. What draws one has to observe this.
#[derive(Clone, Default, PartialEq)]
pub struct Faces(HashMap<AgentKey, Face>);

impl Global for Faces {}

impl Faces {
    /// Takes over how the agents of a machine look.
    pub(super) fn set(machine: &SharedString, faces: Vec<(ProfileId, Face)>, cx: &mut App) {
        let mut all = cx.try_global::<Self>().cloned().unwrap_or_default();
        all.0.retain(|key, _| key.machine != *machine);
        let faces =
            faces.into_iter().map(|(profile, face)| (AgentKey { machine: machine.clone(), profile }, face));
        all.0.extend(faces);
        if cx.try_global::<Self>() != Some(&all) {
            cx.set_global(all);
        }
    }

    fn get<'a>(key: &AgentKey, cx: &'a App) -> Option<&'a Face> {
        cx.try_global::<Self>()?.0.get(key)
    }

    pub fn name(key: &AgentKey, cx: &App) -> Option<SharedString> {
        Self::get(key, cx).map(|face| face.name.clone())
    }

    /// The agent of a machine that others call by this handle.
    pub fn find(machine: &SharedString, handle: &str, cx: &App) -> Option<AgentKey> {
        let all = cx.try_global::<Self>()?.0.keys().filter(|key| key.machine == *machine);
        let profiles: Vec<_> = all.map(|key| key.profile.clone()).collect();
        profile_of(handle, &profiles).map(|profile| AgentKey { machine: machine.clone(), profile })
    }

    /// Draws the photo of an agent. `name` is for one that isn't known now.
    pub fn draw(key: &AgentKey, name: &str, side: Rems, theme: Theme, cx: &App) -> Div {
        let face = Self::get(key, cx);
        let name = face.map_or(name, |face| &face.name);
        theme::face(face.and_then(|face| face.photo.clone()), name, side, color(&key.profile, theme), theme)
    }
}

/// The color of the name of an agent, which is the one of its profile.
pub fn color(profile: &str, theme: Theme) -> Hsla {
    theme.tag(profile_hue(profile))
}
