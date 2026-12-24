mod ago;
mod api;
mod ask;
mod attachment;
mod chat;
mod config;
mod device;
mod effect;
mod failure;
mod files;
mod fonts;
mod gateway;
mod groups;
mod highlight;
mod inbox;
mod joined;
mod layout;
mod lazy;
mod models;
mod origin;
mod picture;
mod preferences;
mod projects;
mod refs;
mod room;
mod routine;
mod routines;
mod screen;
mod secret;
mod seen;
mod settings;
mod shell;
mod sidebar;
mod snippet;
mod store;
mod tags;
mod theme;
mod tiles;
mod transcript;
mod work;
mod workspace;

use gpui::{
    App, AppContext, Bounds, QuitMode, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use workspace::Workspace;

// Every frame makes many small allocations.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    gpui_platform::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            highlight::init(cx);
            preferences::Preferences::init(cx);
            chat::resend::Resends::init(cx);
            workspace::bind_keys(cx);
            cx.on_app_quit(|_| {
                device::end_all();
                files::end_all();
                store::finish()
            })
            .detach();
            cx.set_app_identity("hermes-neutron", "Hermes");
            let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Hermes".into()), ..Default::default() }),
                app_id: Some("hermes-neutron".into()),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Workspace::new(window, cx)))
                .detach_and_log_err(cx);
            cx.activate(true);
        });
}
