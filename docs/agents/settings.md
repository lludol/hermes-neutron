# Settings

Read this before you change the settings, or `src/page.rs`.

## A page of its own

- Only the settings are one. The kanban board and the usage are tabs: [usage.md](usage.md).
- It is in the place of the list and the tiles, with only the rail beside it. While it is there, neither a chat nor a list is in view: `Workspace::is_covered` and `Workspace::listed`. The full width of the two tabs covers the list too. The list comes back as it was, also how far it was scrolled, so a list that can scroll keeps its scroll handle in its view.
- Its bar and the space at its sides are in `src/page.rs`, which the two tabs use too. The bar and the content have the same most that they can be wide, and are centered as one.

## The pages of the settings

- Each page is a `Page` in `src/settings.rs`, with a file of its own: the machines, the chats with their default models (`defaults.rs`), the appearance, and this computer with the opened files (`opened.rs`). A new setting goes to the page that it is about. There is no new page for a single one.
- The menu is beside the page, and above it below `NARROW`. The menu and the title stand still: only what is below the title scrolls, over the whole width, and each page keeps its own place.
- The first part of a page has no title if it would be the one of the page.
- `SettingsView` keeps what was begun on all pages, such as a form, until the settings are closed. What has to go on after that is in the workspace, as `Defaults` is.
- What a page has to read or to ask begins when it is shown for the first time, and once for as long as the settings are open: `SettingsView::prepare`.
- The settings open on the page that was open last, as long as the app runs. They open on the machines if only the user can go on there: without a machine, if their file or the keyring has a problem, or if Hermes refused the login (`Host::needs_user`). A machine that is only off isn't one of these. Without a machine, there is no other page and no menu.
