# Changed copies of dependencies

Each has a line in `[patch.crates-io]` of `Cargo.toml`. When you update GPUI, look at both.

## gpui_platform_linux

Version 0.3.0 from [crates.io](https://crates.io/crates/gpui_platform_linux), under the Apache License 2.0. Only `src/linux/wayland/client.rs` is changed: it uses the first seat of Wayland, which is the user's, and ignores others. The release uses the last one, so the app gets no mouse and no keyboard while the plugin of `cua-driver` is loaded in Hyprland.

Check whether the new release still does that. If not, delete the copy and its `[patch.crates-io]`. If it does, copy the new release here and change it again.

## cosmic-text

Version 0.19.0 from [crates.io](https://crates.io/crates/cosmic-text), under the MIT License or the Apache License 2.0, without its tests, benches and scripts. The release opens and reads every font file before the window comes, which takes seconds after a boot ([zed-industries/gpui#92](https://github.com/zed-industries/gpui/issues/92)). It opens them again for the first text of each weight, and one by one for a letter that the font doesn't have. The copy asks the index of fontconfig instead, on Linux only:

- `src/font/index.rs` and `src/font/index/translate.rs` are new. They load `libfontconfig.so.1` while the app runs, so nothing has to be installed to build or to start it. Without it, all is as in the release. `src/font/no_index.rs` stands in on other systems.
- `src/font/system.rs` takes the fonts and the weights of variable ones from the index.
- `src/font/fallback/mod.rs` and `src/shape.rs` leave out fonts that don't have the letter that is looked for.
- `Cargo.toml` has `libloading`, and not what only the tests need.

Each change in a file of the release has a comment with `Changed:`. `cargo test` runs the tests of `translate.rs`, and `cargo test -p cosmic-text` those of the whole copy. Two of these take the fonts of your computer and are only run if you ask for them, best after each update: they compare the index with a scan of all files, and the fonts that both find for letters of all scripts.

```sh
cargo test --release -p cosmic-text --lib -- --ignored --nocapture
```

Delete the copy once GPUI doesn't read all fonts at the start. The issue is open.
