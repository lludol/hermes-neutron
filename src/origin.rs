//! The names of the machine and the profile before a title in a list.

use crate::{
    ids::ProfileId,
    theme::{Theme, beside_text, profile_dot, scaled, small_text_width},
};
use gpui::{AnyElement, App, FontWeight, Pixels, SharedString, Window, div, prelude::*, px};

/// In a narrower list, a tag is only a dot, to leave room for the title.
const TAG_WIDTH: Pixels = px(330.);

/// The most of a row that the names of the machine and the profile take.
const MAX_ORIGIN: f32 = 0.4;

/// The part of that which a machine with a long name can always have.
const MACHINE_SHARE: f32 = 0.45;

const PROFILE_WEIGHT: FontWeight = FontWeight::SEMIBOLD;

/// What is between them in a tooltip. Its spaces have to keep their width.
const SEPARATOR: &str = "\u{a0}·\u{a0}";

/// How much space the names before a title have.
#[derive(Clone, Copy)]
pub struct OriginWidths {
    /// If there are several machines.
    machine: Option<Pixels>,
    profile: Pixels,
}

impl OriginWidths {
    /// The widths of the names before all titles, so that each kind of name has its own column.
    pub fn new<'a>(
        machines: Option<impl Iterator<Item = &'a SharedString>>,
        profiles: impl Iterator<Item = &'a ProfileId>,
        list: Pixels,
        window: &Window,
    ) -> Self {
        let widest = |names: &mut dyn Iterator<Item = SharedString>, weight| {
            let widths = names.map(|name| small_text_width(name, weight, window));
            // Rounded up, or the widest name could be cut off.
            widths.fold(px(0.), Pixels::max).ceil() + px(1.)
        };
        let max = list * MAX_ORIGIN;
        let profile = widest(&mut profiles.map(ProfileId::text), Some(PROFILE_WEIGHT));
        let Some(machines) = machines else { return Self { machine: None, profile: profile.min(max) } };
        let machine = widest(&mut machines.cloned(), None);
        // If there isn't enough space, each has at least its share, and what the other one leaves.
        let share = max * MACHINE_SHARE;
        let machine = machine.min(share.max(max - profile));
        Self { machine: Some(machine), profile: profile.min(max - machine) }
    }

    /// The names of the machine, if there are several, and of the profile. In a narrow list, there is only
    /// a dot for the profile.
    pub fn draw(
        self,
        machine: Option<SharedString>,
        profile: &ProfileId,
        hue: f32,
        is_narrow: bool,
        theme: Theme,
    ) -> AnyElement {
        let color = theme.tag(hue);
        if is_narrow {
            return beside_text().child(profile_dot(color)).into_any_element();
        }
        let names = div().flex().flex_none().gap_2().text_xs();
        let machine = self
            .machine
            .map(|width| div().flex_none().w(width).truncate().text_color(theme.faint).children(machine));
        let name = div().flex_none().w(self.profile).truncate().font_weight(PROFILE_WEIGHT);
        names.children(machine).child(name.text_color(color).child(profile.text())).into_any_element()
    }
}

/// Whether there is only space for dots before and after the titles.
pub fn is_narrow(list: Pixels, cx: &App) -> bool {
    list < scaled(TAG_WIDTH, cx)
}

/// The title for a tooltip, with the names if the row has no space for them.
pub fn full_title(
    title: &SharedString,
    machine: Option<&SharedString>,
    profile: &ProfileId,
    is_narrow: bool,
) -> SharedString {
    match (is_narrow, machine) {
        (false, _) => title.clone(),
        (true, None) => format!("{title}\n{profile}").into(),
        (true, Some(machine)) => format!("{title}\n{machine}{SEPARATOR}{profile}").into(),
    }
}
