# hermes-neutron

A small, fast, native desktop client for [Hermes Agent](https://github.com/NousResearch/hermes-agent). A neutron is what you get without the electron.

This is an unofficial client. It is not made or endorsed by Nous Research.

| Light | Dark |
|---|---|
| ![The app in light mode](screenshots/light.png) | ![The app in dark mode](screenshots/dark.png) |

## Why

Because I am pissed off by slow and buggy Electron web apps.

And because I use maybe 10% of the features of the Hermes desktop app. I don't need the other 90%, and I don't want to pay for them with lag and bugs.

So this is the 10% that I use, with no browser inside. It is written in Rust with [GPUI](https://github.com/zed-industries/gpui), the UI framework of the Zed editor, which draws on the GPU.

## What it does

- Lists the chats of all profiles of all your machines, the most recent first, each with its profile and its last update. Like the official app, it leaves out runs that are no chats, such as scheduled ones and `hermes -z`
- Shows in that list where Hermes works, where it waits for you, and what it finished that you haven't opened yet
- Searches that list by title, profile, machine and tag
- Shows the tags of the plugin [Chat Tags](https://github.com/lludol/hermes-chat-tags)
- Opens a chat with its replies, thoughts and tool calls, and lets you write in it
- Archives and deletes chats with a right-click in the list
- Shows many chats at once, in tabs and tiles, and brings them back at the next launch
- Starts a new chat with the profile that you pick
- Sends files and images, and shows, opens or saves the ones that Hermes sends
- Shows the model of each chat, and changes it for that chat only
- Shows what Hermes does while it works: thinking, running a tool, writing, or waiting for you
- Shows a chat at once when you come back to it: the last 12 stay in memory, and likely next ones are read ahead
- Draws only what changed and what is in view, to keep up with fast screens
- Queues what you send while Hermes works, shows the whole queue, and cancels messages in it
- Stops a turn, and shows Hermes' questions and permission requests
- Tells you with a notification when Hermes is done or needs you, while you use another window
- Has a sidebar that you can resize by dragging its edge, and that keeps its width
- Follows the light or dark mode of the OS

That's it for now. A feature gets in only if I use it.

## Tabs and tiles

| To | Do this |
|---|---|
| Open a chat in place of the current one | Click it in the list |
| Open it in a new tab | Middle-click it in the list |
| Close a tab | Middle-click it, or click its × |
| Split the view | Drag a tab, or a chat of the list, to a side of a tile |
| Move a tab to another tile | Drag it to the middle of that tile, or between its tabs |
| Resize tiles | Drag the border between them |

A tab shows a spinner while Hermes works, and a bell when it waits for you. The list shows the same for all chats, also those that you started in another app. A green dot in the list marks a chat that changed since you last had it in view here.

## Tags

If the plugin [Chat Tags](https://github.com/lludol/hermes-chat-tags) is installed on a gateway, each chat in the list shows its tag: `#doing`, `#waiting`, `#later`, `#done` or `#ref`. Search for `#waiting` to see only those chats.

The plugin sets the tags on the gateway, and this app only reads them. It works with tags in titles and without. In a narrow list, a tag is a dot in its color.

## Files

Attach files with the paperclip, by dropping them on a chat, or by pasting them. An image can have 25 MB, and any other file 50 MB.

Images that Hermes sends are shown in the chat, and a click opens them. Documents and media have an Open button. Everything else, such as scripts and programs, can only be saved. An image on the web is only fetched when you click Show, since fetching it could tell its server what is in your chat.

## Models

Click the model below the message to pick another one. The list is grouped by provider, because two providers can have the same model. The star makes a favorite, which is shown first. If Hermes is working, the new model is used from the next turn on. Hermes may ask you to confirm an expensive model.

Your favorites start as those of the official app on this computer. Once you change one here, this app keeps its own list and the official app doesn't see it.

## Run it

You need [Rust](https://rustup.rs) and a running Hermes gateway.

```bash
git clone https://github.com/lludol/hermes-neutron
cd hermes-neutron
cargo run --release
```

The first launch asks for the address, username and password of a machine that runs Hermes. The gear above the list opens the same page later, to add, edit or remove machines.

Only gateways that you host yourself, with a username and a password, work for now. The address must use https, except on this computer.

## Where things are kept

- **Passwords** are in the keyring of the OS only: the Secret Service on Linux (GNOME Keyring, KWallet or KeePassXC), the Keychain on macOS, and the Credential Manager on Windows. Without a keyring, the app says so and saves no password.
- **Machines**, without their passwords, are in `~/.config/hermes-neutron/machines.json`.
- **Favorite models** are in `~/.config/hermes-neutron/favorite-models.json`.
- **Files that you open** are copied to `~/.cache/hermes-neutron/files`, and deleted at the first launch after a day. Files that you save go to your downloads.
- **When you last saw which chat** is in `~/.local/state/hermes-neutron/seen.json`. Hermes and its other apps don't get to know it.
- **Open chats** (their ids and titles) and the width of the sidebar are in `~/.local/state/hermes-neutron`.

Earlier versions used a `.env` file. If there is one and no machine is saved yet, the app takes it over at launch. You can delete the file after that.

`cargo test` runs the tests, which need no gateway. Only Linux is tested.

## License

[MIT](LICENSE). The icons in `assets` are from [Lucide](https://lucide.dev), under [their own license](assets/LICENSE-LUCIDE).
