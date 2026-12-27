# Changed copies of dependencies

Each has a line in `[patch.crates-io]` of `Cargo.toml`. When you update GPUI, look at both.

## gpui_platform_linux

Version 0.3.0 from [crates.io](https://crates.io/crates/gpui_platform_linux), under the Apache License 2.0. Two things are changed, both only for Wayland:

- **The first seat**, in `src/linux/wayland/client.rs`. The copy uses the first seat, which is the user's, and ignores others. The release uses the last one, so the app gets no mouse and no keyboard while the plugin of `cua-driver` is loaded in Hyprland.
- **Pictures and files in the clipboard**. The release offers every item as text, and sends its text for whatever type a program asks for. So a picture can't be pasted anywhere, and a file is pasted as its path.
  - `src/linux/wayland/clipboard/offer.rs` is new. It says which types an item is offered as, and what is sent for each. Text is offered and sent as in the release.
  - `write_to_clipboard` in `client.rs`, and `send` in `clipboard.rs`, use it.
  - `send_bytes` in `clipboard.rs` makes the pipe non-blocking. The release writes all at once, so the app would stand still until the other program has read a picture.

The changes for the clipboard have a comment with `Changed:`. `cargo test` runs the tests of `offer.rs`, through `tests/vendor.rs`.

With a new release, check for each of the two whether it is still needed:

- Which seat is used, in `client.rs`.
- Which types `write_to_clipboard` offers, what `send` does with the type, and whether `send_bytes` can block. Then copy a picture of 20 MB and a file in the app, look at `wl-paste --list-types`, and compare `wl-paste -t image/png` with the original. Paste the file in a file manager, and copy a text.
- Whether X11 (`write_to_clipboard` in `src/linux/x11/client.rs`), macOS and Windows write pictures and files now. Then change `Takes` in `src/files/clip.rs`.

If neither is needed, delete the copy and its `[patch.crates-io]`. If not, copy the new release here and change it again.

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
