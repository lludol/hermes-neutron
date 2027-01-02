mod agents;
mod ago;
mod api;
mod aside;
mod ask;
mod attachment;
mod board;
mod chat;
mod commands;
mod config;
mod context;
mod device;
mod dm;
mod drafts;
mod drawings;
mod effect;
mod failure;
mod files;
mod find;
mod fonts;
mod gateway;
mod goal;
mod groups;
mod highlight;
mod history;
mod ids;
mod inbox;
mod joined;
mod kanban;
mod layout;
mod lazy;
mod limits;
mod models;
mod origin;
mod page;
mod picture;
mod preferences;
mod projects;
mod quote;
#[cfg(test)]
mod random;
mod refs;
mod room;
mod routine;
mod routines;
mod screen;
mod second;
mod secret;
mod seen;
mod settings;
mod shell;
mod side;
mod sidebar;
mod sign_ins;
mod snippet;
mod steps;
mod store;
mod suggest;
mod tags;
mod terminal;
mod theme;
mod tiles;
mod today;
mod todo;
mod transcript;
mod usage;
mod voice;
mod warnings;
mod words;
mod work;
mod workspace;

use gpui::{
    App, AppContext, Bounds, QuitMode, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use second::Second;
use workspace::Workspace;

// Every frame makes many small allocations.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let is_alone = store::is_alone();
    gpui_platform::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            highlight::init(cx);
            drawings::init(cx);
            preferences::Preferences::init(cx);
            cx.set_app_identity("hermes-neutron", "Hermes");
            if !is_alone {
                // It reads and writes nothing of what the first one keeps.
                let scale =
                    f32::from(preferences::Preferences::of(cx).font_size) / f32::from(theme::TEXT_SIZE);
                gpui_kit::open_window(options(460. * scale, 240. * scale, cx), cx, |window, cx| {
                    cx.new(|cx| Second::new(window, cx))
                })
                .detach_and_log_err(cx);
                return cx.activate(true);
            }
            chat::resend::Resends::init(cx);
            drafts::Drafts::init(cx);
            files::Copies::init(cx);
            files::Copies::keep_clean(cx);
            workspace::bind_keys(cx);
            cx.on_app_quit(|cx| {
                device::end_all();
                files::end_all();
                voice::end_all();
                terminal::end_all();
                files::Copies::of(cx).finish();
                drop(drafts::Drafts::save(cx));
                store::finish()
            })
            .detach();
            gpui_kit::open_window(options(1200., 800., cx), cx, |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

fn options(width: f32, height: f32, cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Hermes".into()), ..Default::default() }),
        app_id: Some("hermes-neutron".into()),
        ..Default::default()
    }
}
