//! What the app asks in a dialog: whether something that can't be taken back is meant, and for a name. It also opens
//! those that only explain something.

use gpui::{App, Entity, Pixels, SharedString, Window, div, prelude::*};
use gpui_kit::component::{
    WindowExt,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    dialog::{Confirm, DialogFooter, DialogId},
    input::{Input, InputState},
};
use std::{cell::Cell, rc::Rc};

/// How many chats a question names, and how many letters of a title it shows.
const MAX_NAMED: usize = 5;
const MAX_TITLE: usize = 60;

/// Asks in a dialog, and calls `act` if the user presses the button that agrees. “Cancel” has the focus at
/// first, Escape cancels too, and Enter only presses the button that has the focus.
pub fn confirm(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    agree: &'static str,
    window: &mut Window,
    cx: &mut App,
    act: impl Fn(&mut App) + Clone + 'static,
) {
    confirm_with(title, text, None, agree, window, cx, move |_, cx| act(cx));
}

/// The same with something `more` that the user can tick, and that isn't meant without that. The box has the
/// focus at first.
pub fn confirm_with(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    more: Option<SharedString>,
    agree: &'static str,
    window: &mut Window,
    cx: &mut App,
    act: impl Fn(bool, &mut App) + Clone + 'static,
) {
    let (title, text) = (title.into(), text.into());
    let (is_ticked, is_agreed) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (act, ticked) = (act.clone(), is_ticked.clone());
        let more = more.clone().map(|more| {
            let ticked = is_ticked.clone();
            let checkbox = Checkbox::new("more").checked(ticked.get()).label(more);
            let checkbox = checkbox.on_click(move |is_ticked, window, _| {
                ticked.set(*is_ticked);
                window.refresh();
            });
            div().pt_3().child(checkbox)
        });
        let cancel = Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx));
        let (clicked, was_clicked) = (is_agreed.clone(), is_agreed.clone());
        let agree = Button::new("ok").label(agree).danger().on_click(move |_, window, cx| {
            clicked.set(true);
            window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
        });
        dialog
            .centered()
            .p_6()
            .title(div().text_xl().child(title.clone()))
            .description(text.clone())
            .children(more)
            .footer(DialogFooter::new().child(cancel).child(agree))
            // GPUI Kit also calls this for an Enter that no button took, such as after a click at the top of the window
            // took the focus from “Cancel”. Only the button itself agrees.
            .on_ok(move |_, _, cx| {
                let is_agreed = was_clicked.take();
                if is_agreed {
                    act(ticked.get(), cx);
                }
                is_agreed
            })
    });
}

/// Opens a dialog with something to read. It has its own buttons, of which one closes it, as Escape does.
pub fn show<V: Render>(
    title: impl Into<SharedString>,
    content: Entity<V>,
    window: &mut Window,
    cx: &mut App,
) {
    show_until(title, content, |_| {}, window, cx);
}

/// The same for something that needs as much space as there is.
pub fn show_large<V: Render>(
    title: impl Into<SharedString>,
    content: Entity<V>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = title.into();
    window.open_dialog(cx, move |dialog, window, _| {
        let title = div().text_xl().child(title.clone());
        let dialog = dialog.centered().close_button(false).p_6().title(title).w(large_width(window));
        dialog.child(content.clone())
    });
}

/// How wide such a dialog is.
pub fn large_width(window: &Window) -> Pixels {
    window.viewport_size().width * 0.92
}

/// The same for something to fill in. It calls `closed` if the user closes it without one of its buttons.
pub fn show_until<V: Render>(
    title: impl Into<SharedString>,
    content: Entity<V>,
    closed: impl Fn(&mut App) + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
) -> DialogId {
    let title = title.into();
    window.open_dialog(cx, move |dialog, _, _| {
        let (title, closed) = (div().text_xl().child(title.clone()), closed.clone());
        let dialog = dialog.centered().close_button(false).p_6().title(title).child(content.clone());
        dialog.on_close(move |_, _, cx| closed(cx))
    })
}

/// The names of these chats for a question, each in quotes.
fn named(titles: &[SharedString]) -> Vec<String> {
    let names = titles.iter().take(MAX_NAMED).map(|title| match title.char_indices().nth(MAX_TITLE) {
        Some((end, _)) => format!("“{}…”", title[..end].trim_end()),
        None => format!("“{title}”"),
    });
    let mut names = names.collect::<Vec<_>>();
    if titles.len() > MAX_NAMED {
        names.push(format!("and {} more", titles.len() - MAX_NAMED));
    }
    names
}

/// Says that messages of these chats are still being sent, for a question.
fn on_their_way(titles: &[SharedString]) -> String {
    match &named(titles)[..] {
        [name] => format!("Your message in {name} is still on its way to Hermes."),
        names => {
            format!(
                "Your messages in these chats are still on their way to Hermes:\n{}\n\n",
                names.join("\n")
            )
        }
    }
}

/// Says what is lost if the user does this now, such as “close the app”, while messages of these chats are being sent.
pub fn what_may_not_arrive(titles: &[SharedString], act: &str) -> String {
    let (space, it) = if titles.len() == 1 { (" ", "it") } else { ("", "they") };
    format!(
        "{}{space}If you {act} now, {it} may not arrive, and what you wrote is lost.",
        on_their_way(titles)
    )
}

/// Says that messages of these chats and groups are lost if the user does this now, since they can't be saved. `why` goes
/// on with the sentence.
pub fn what_isnt_saved(titles: &[SharedString], why: &str, act: &str) -> String {
    match &named(titles)[..] {
        [name] => format!(
            "Your message in {name} can't be saved on this computer: {why}. If you {act} now, it is lost."
        ),
        names => format!(
            "Your messages in these chats can't be saved on this computer:\n{}\n\nWhy: {why}. If you {act} now, they are lost.",
            names.join("\n")
        ),
    }
}

/// Says that answers to questions on the side are lost if the user does this now, such as “close the app”.
pub fn what_is_not_answered(titles: &[SharedString], act: &str) -> String {
    match &named(titles)[..] {
        [name] => format!(
            "Hermes is still answering a question on the side in {name}. If you {act} now, the answer is lost."
        ),
        names => format!(
            "Hermes is still answering questions on the side in these chats:\n{}\n\nIf you {act} now, the \
             answers are lost.",
            names.join("\n")
        ),
    }
}

/// The same for the files of messages to these groups that weren't sent. Their words are saved.
pub fn what_files_go(titles: &[SharedString], act: &str) -> String {
    let again = format!("If you {act} now, you have to add them again.");
    match &named(titles)[..] {
        [name] => format!("Your message in {name} isn't sent yet, and its files aren't saved. {again}"),
        names => {
            let names = names.join("\n");
            format!(
                "Your messages in these groups aren't sent yet, and their files aren't saved:\n{names}\n\n{again}"
            )
        }
    }
}

/// Says that what the user wrote in the purpose and notes of these groups is lost if the user does this now.
pub fn what_notes_go(titles: &[SharedString], act: &str) -> String {
    match &named(titles)[..] {
        [name] => format!(
            "What you changed in the purpose and notes of {name} isn't saved yet. If you {act} now, it is lost."
        ),
        names => format!(
            "What you changed in the purpose and notes of these groups isn't saved yet:\n{}\n\nIf you {act} now, it \
             is lost.",
            names.join("\n")
        ),
    }
}

/// Says what can happen if the user does this now, while a goal or a loop is being made in these chats.
pub fn what_may_start(titles: &[SharedString], act: &str) -> String {
    let (names, it) = match &named(titles)[..] {
        [name] => (format!(" {name}. "), "this chat"),
        names => (format!(" these chats:\n{}\n\n", names.join("\n")), "these chats"),
    };
    format!(
        "A goal or loop is just being started in{names}If you {act} now, what you wrote may be lost, and {it} may \
         keep a goal without your limit."
    )
}

/// Says what is lost if these chats lose the access to the computer now, for a question.
pub fn what_ends(titles: &[SharedString]) -> String {
    let names = named(titles);
    let (who, whose) = match &names[..] {
        [name] => (format!("{name} isn't done, and has access to your computer. "), "this chat runs"),
        _ => {
            let names = names.join("\n");
            (format!("These chats aren't done, and have access to your computer:\n{names}\n\n"), "they run")
        }
    };
    let lost = "This ends the access and everything that";
    format!("{who}{lost} {whose} on it. What isn't finished is lost.")
}

/// Says that programs in these terminals may end if the user does this now. The app can't know whether one still runs.
pub fn what_shells_end(titles: &[SharedString], act: &str) -> String {
    match &named(titles)[..] {
        [name] => format!(
            "A program may still run in {name}. If you {act} now, its shell ends, and what isn't finished is lost."
        ),
        names => format!(
            "Programs may still run in these terminals:\n{}\n\nIf you {act} now, their shells end, and what isn't \
             finished is lost.",
            names.join("\n")
        ),
    }
}

/// Says that what the user dictated in these chats isn't written down yet, for a question.
pub fn what_was_said(titles: &[SharedString]) -> String {
    match &named(titles)[..] {
        [name] => format!("What you said in {name} isn't written down yet, and will be lost."),
        names => {
            format!("What you said isn't written down yet, and will be lost, in:\n{}", names.join("\n"))
        }
    }
}

/// Asks for a name in a dialog, and calls `act` with it. Enter agrees, and Escape cancels.
pub fn name(
    title: &'static str,
    old: SharedString,
    agree: &'static str,
    window: &mut Window,
    cx: &mut App,
    act: impl Fn(String, &mut App) + Clone + 'static,
) {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name").default_value(old));
    let field = input.clone();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (act, input) = (act.clone(), field.clone());
        dialog
            .confirm()
            .centered()
            .p_6()
            .title(div().text_xl().child(title))
            .child(div().pt_2().child(Input::new(&field)))
            .ok_text(agree)
            .on_ok(move |_, _, cx| {
                let name = input.read(cx).value().split_whitespace().collect::<Vec<_>>().join(" ");
                // Without a name, the dialog stays.
                if !name.is_empty() {
                    act(name.clone(), cx);
                }
                !name.is_empty()
            })
    });
    input.update(cx, |input, cx| {
        input.focus(window, cx);
        input.select_all(window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_which_chats_lose_something() {
        let end = "on it. What isn't finished is lost.";
        assert_eq!(
            what_ends(&["Tidy up".into()]),
            format!(
                "“Tidy up” isn't done, and has access to your computer. This ends the access and everything \
                that this chat runs {end}"
            )
        );
        assert_eq!(
            what_ends(&["Tidy up".into(), "Tests".into()]),
            format!(
                "These chats aren't done, and have access to your computer:\n“Tidy up”\n“Tests”\n\nThis ends \
                the access and everything that they run {end}"
            )
        );
    }

    #[test]
    fn says_which_shells_end() {
        assert_eq!(
            what_shells_end(&["Home: Terminal".into()], "close the app"),
            "A program may still run in “Home: Terminal”. If you close the app now, its shell ends, and what isn't \
             finished is lost."
        );
        let two = what_shells_end(&["Terminal".into(), "Terminal 2".into()], "close the app");
        assert!(
            two.contains("terminals:\n“Terminal”\n“Terminal 2”\n\nIf you close the app now, their"),
            "{two}"
        );
    }

    #[test]
    fn says_what_a_goal_leaves_behind() {
        assert_eq!(
            what_may_start(&["Roof".into()], "close the app"),
            "A goal or loop is just being started in “Roof”. If you close the app now, what you wrote may be lost, \
             and this chat may keep a goal without your limit."
        );
        let two = what_may_start(&["Roof".into(), "Tests".into()], "close the app");
        assert!(two.contains("in these chats:\n“Roof”\n“Tests”\n\nIf you"), "{two}");
    }

    #[test]
    fn says_which_messages_may_not_arrive() {
        assert_eq!(
            what_may_not_arrive(&["Roof".into()], "close the app"),
            "Your message in “Roof” is still on its way to Hermes. If you close the app now, it may not arrive, \
             and what you wrote is lost."
        );
        assert_eq!(
            what_may_not_arrive(&["Roof".into(), "Trip".into()], "close the app"),
            "Your messages in these chats are still on their way to Hermes:\n“Roof”\n“Trip”\n\nIf you close the \
             app now, they may not arrive, and what you wrote is lost."
        );
    }

    #[test]
    fn says_what_is_only_in_the_app() {
        assert_eq!(
            what_isnt_saved(&["Garden".into()], "the disk is full", "close the app"),
            "Your message in “Garden” can't be saved on this computer: the disk is full. If you close the app now, \
             it is lost."
        );
        assert_eq!(
            what_isnt_saved(&["Garden".into(), "Trip".into()], "the disk is full", "close the app"),
            "Your messages in these chats can't be saved on this computer:\n“Garden”\n“Trip”\n\nWhy: the disk is full. \
             If you close the app now, they are lost."
        );
        assert_eq!(
            what_files_go(&["Garden".into()], "close the app"),
            "Your message in “Garden” isn't sent yet, and its files aren't saved. If you close the app now, you \
             have to add them again."
        );
    }

    #[test]
    fn says_which_notes_are_lost() {
        assert_eq!(
            what_notes_go(&["Garden".into()], "close the app"),
            "What you changed in the purpose and notes of “Garden” isn't saved yet. If you close the app now, it is \
             lost."
        );
        assert_eq!(
            what_notes_go(&["Garden".into(), "Trip".into()], "remove the machine"),
            "What you changed in the purpose and notes of these groups isn't saved yet:\n“Garden”\n“Trip”\n\nIf you \
             remove the machine now, it is lost."
        );
    }

    #[test]
    fn says_which_answers_are_lost() {
        assert_eq!(
            what_is_not_answered(&["Roof".into()], "close the app"),
            "Hermes is still answering a question on the side in “Roof”. If you close the app now, the answer is \
             lost."
        );
        assert_eq!(
            what_is_not_answered(&["Roof".into(), "Trip".into()], "close the app"),
            "Hermes is still answering questions on the side in these chats:\n“Roof”\n“Trip”\n\nIf you close the \
             app now, the answers are lost."
        );
    }

    #[test]
    fn a_question_stays_short() {
        let titles = (1..=8).map(|index| format!("Chat {index}").into()).collect::<Vec<_>>();
        let text = what_ends(&titles);
        assert!(text.contains("“Chat 5”\nand 3 more\n"));
        assert!(!text.contains("Chat 6"));
        let text = what_ends(&["é".repeat(300).into()]);
        assert!(text.starts_with(&format!("“{}…”", "é".repeat(MAX_TITLE))));
    }
}
