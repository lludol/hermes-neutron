//! Runs the tests of what is new in `vendor/`, since `cargo test` leaves out the tests of dependencies.

#[allow(dead_code, reason = "only the tests in it are used here")]
#[path = "../vendor/cosmic-text/src/font/index/translate.rs"]
mod translate;

#[cfg(target_os = "linux")]
#[allow(dead_code, reason = "only the tests in it are used here")]
#[path = "../vendor/gpui_platform_linux/src/linux/wayland/clipboard/offer.rs"]
mod offer;
