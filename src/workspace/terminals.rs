//! The terminals in the tiles. One opens only here, and only with a click of the user: from the menu for a new chat, or
//! from the dialog about a sign-in. Which machine and profile it is on is the user's choice, and said before.

use super::Workspace;
use crate::{
    ask,
    ids::{ProfileId, TerminalId},
    sidebar::profile_line,
    sign_ins::{OpenTerminal, SignIns},
    terminal::{TerminalEvent, TerminalKey, TerminalView},
    theme::{Theme, title_tooltip},
};
use gpui::{App, Context, Entity, SharedString, WeakEntity, Window, div, prelude::*, rems};
use gpui_kit::component::{Sizable, WindowExt, button::Button};

impl Workspace {
    /// Opens a terminal at once if there is one place for it. Otherwise the user chooses the machine and the profile.
    pub(super) fn choose_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choices = self.sidebar.read(cx).choices();
        if let [(machine, _, profiles)] = &choices[..]
            && let [profile] = &profiles[..]
        {
            return self.open_terminal(machine.clone(), profile.clone(), None, window, cx);
        }
        let workspace = cx.weak_entity();
        let chooser = cx.new(|_| Chooser { workspace, choices });
        ask::show("Open a terminal", chooser, window, cx);
    }

    /// Opens a terminal for a new sign-in, or shows the one that was opened for it before.
    pub(super) fn open_to_renew(
        &mut self,
        _: &Entity<SignIns>,
        event: &OpenTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let OpenTerminal { machine, profile, provider } = event;
        let open = self.terminals_of(machine, cx).into_iter();
        let open = open.filter(|it| it.read(cx).key.profile == *profile);
        if let Some(open) = open.into_iter().find(|it| it.read(cx).is_to_renew(provider)) {
            self.close_settings(cx);
            return self.tiles.update(cx, |tiles, cx| tiles.show(&open.into(), window, cx));
        }
        self.open_terminal(machine.clone(), profile.clone(), Some(provider.clone()), window, cx);
    }

    fn open_terminal(
        &mut self,
        machine: SharedString,
        profile: ProfileId,
        renewing: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.host(&machine) else { return };
        let session = host.connection.as_ref().map(|(_, session)| session.clone());
        let name = (self.hosts.len() > 1).then(|| host.machine.name.clone());
        let id = TerminalId::new(uuid::Uuid::new_v4().to_string());
        let key = TerminalKey { machine, profile, id };
        let taken = self.tiles.read(cx).terminals().into_iter().map(|it| it.read(cx));
        let taken = taken.filter(|it| (&it.key.machine, &it.key.profile) == (&key.machine, &key.profile));
        let number = first_free(&taken.map(TerminalView::number).collect::<Vec<_>>());
        let terminal = cx.new(|cx| TerminalView::new(key, name, number, session, renewing, window, cx));
        cx.subscribe(&terminal, |this, _, event, cx| match event {
            // The tab shows some of it.
            TerminalEvent::Changed => this.tiles.update(cx, |_, cx| cx.notify()),
        })
        .detach();
        self.close_settings(cx);
        self.tiles.update(cx, |tiles, cx| tiles.add(terminal.into(), window, cx));
    }

    pub(super) fn terminals_of(&self, machine: &SharedString, cx: &App) -> Vec<Entity<TerminalView>> {
        let open = self.tiles.read(cx).terminals().into_iter();
        open.filter(|it| it.read(cx).key.machine == *machine).collect()
    }

    /// Says on each terminal which machine it is on, if there are several.
    pub(super) fn name_terminals(&self, cx: &mut Context<Self>) {
        for terminal in self.tiles.read(cx).terminals() {
            let name = self.host(&terminal.read(cx).key.machine).map(|host| host.machine.name.clone());
            let name = name.filter(|_| self.hosts.len() > 1);
            terminal.update(cx, |terminal, cx| terminal.set_machine(name, cx));
        }
    }

    pub(super) fn remove_terminals_of(
        &self,
        machine: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for terminal in self.terminals_of(machine, cx) {
            terminal.update(cx, |terminal, cx| terminal.leave(cx));
            self.tiles.update(cx, |tiles, cx| tiles.remove(&terminal.into(), window, cx));
        }
    }

    /// Says which programs in terminals may end if the user does this now, on all machines or on one.
    pub(super) fn what_shells_end(
        &self,
        machine: Option<&SharedString>,
        act: &str,
        cx: &App,
    ) -> Option<String> {
        let open = self.tiles.read(cx).terminals().into_iter().map(|it| it.read(cx));
        let open =
            open.filter(|it| it.may_lose() && machine.is_none_or(|machine| it.key.machine == *machine));
        let titles = open.map(|it| it.title().clone()).collect::<Vec<_>>();
        (!titles.is_empty()).then(|| ask::what_shells_end(&titles, act))
    }
}

/// The least number from 1 that none of them has.
fn first_free(taken: &[usize]) -> usize {
    (1..).find(|number| !taken.contains(number)).unwrap_or(1)
}

/// Asks on which machine and with which profile a terminal opens.
struct Chooser {
    workspace: WeakEntity<Workspace>,
    choices: Vec<(SharedString, SharedString, Vec<ProfileId>)>,
}

impl Render for Chooser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let intro = "A shell on the machine of Hermes, with all rights of the user that Hermes runs as. The profile \
                     decides which settings the command “hermes” uses there. Hermes itself doesn't see the terminal.";
        let mut rows = div().id("places").flex().flex_col().gap_1().max_h(rems(24.)).overflow_y_scroll();
        for (place, (machine, name, profiles)) in self.choices.iter().enumerate() {
            if self.choices.len() > 1 {
                let name = div().flex_none().px_2().pt_2().truncate().child(name.clone());
                rows = rows.child(name.text_xs().text_color(theme.muted));
            }
            for (index, profile) in profiles.iter().enumerate() {
                let (workspace, machine, chosen) = (self.workspace.clone(), machine.clone(), profile.clone());
                let row =
                    div().id(("place", place * 1000 + index)).px_2().py_1().rounded_md().cursor_pointer();
                let row = row.hover(|style| style.bg(theme.hover)).child(profile_line(profile, cx));
                // A long name is cut off.
                let row = row.tooltip(title_tooltip(profile.text()));
                rows = rows.child(row.on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let (machine, profile) = (machine.clone(), chosen.clone());
                    workspace
                        .update(cx, |this, cx| this.open_terminal(machine, profile, None, window, cx))
                        .ok();
                }));
            }
        }
        let cancel = Button::new("cancel").small().outline().label("Cancel");
        let cancel = cancel.on_click(|_, window, cx| window.close_dialog(cx));
        let content = div().flex().flex_col().gap_3().pt_2().text_sm().text_color(theme.text).child(intro);
        content.child(rows).child(div().flex().justify_end().child(cancel))
    }
}

#[cfg(test)]
mod tests {
    use super::first_free;

    #[test]
    fn a_number_is_used_again() {
        assert_eq!(first_free(&[]), 1);
        assert_eq!(first_free(&[1, 2, 4]), 3);
        assert_eq!(first_free(&[2]), 1);
    }
}
