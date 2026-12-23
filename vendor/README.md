# Changed copies of dependencies

`gpui_platform_linux` is version 0.3.0 from [crates.io](https://crates.io/crates/gpui_platform_linux), under the Apache License 2.0. Only `src/linux/wayland/client.rs` is changed: it uses the first seat of Wayland, which is the user's, and ignores others. The release uses the last one, so the app gets no mouse and no keyboard while the plugin of `cua-driver` is loaded in Hyprland.

When you update GPUI, check whether the new release still does that. If not, delete the copy and its `[patch.crates-io]` in `Cargo.toml`. If it does, copy the new release here and change it again.
