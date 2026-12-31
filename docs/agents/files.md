# Files

Read this before you change files in messages, or what is opened, saved or deleted on this computer.

## Files in a message

- In a chat, `@` lists the files and folders where the chat works: `src/chat/files_at.rs`. It is the list of the agents of a group, and both are in `src/suggest.rs`.
- It offers only what Hermes reads as a file or a folder, and writes it as `refs::path_reference` does. The other kinds that Hermes completes need their own look at what Hermes does with them.
- Enter takes what is in the list and never sends. Right after typing, it waits a moment for the answer of Hermes: `FileList` in `src/chat/files_at.rs`.
- The list never covers a card above the message box. A card closes it at once, and there is none while one is there. For the moment that a card takes no click, Enter and Tab do nothing, since they were meant for the list.
- Hermes stores what it read behind the words of the user. `refs::authored` cuts it off, so that a message is always shown, changed and sent again as it was written.
- A line `::preview{file="…"}` in an answer is the box of that file, as a `MEDIA:` line is, if its path is absolute: `split_reply` in `src/refs.rs`. The app shows no page of Hermes itself.

## Files that are opened and saved

- A file that the user opens is temporary, and one that he saves is his. There is one copy: “Open” takes the saved file, then the copy in the cache, and only then downloads it. “Save” moves the copy to `Hermes` in the downloads, and downloads only without one. `Copies` in `src/files/copies.rs` does all of it, for chats and groups alike, and keeps the record.
- “Open”, “Show in folder” and “Copy” do nothing on the desktop once their tab is closed, and “Save” goes on. A closed chat can stay in memory, so it is told: `Files::set_closed`. A download that it began goes on to the cache, and opens if the chat has a tab again by then. The view of a group goes with its tab.
- Each row asks the record what it shows, so all tabs agree at once. The record is in memory and drawing never looks at the disk. The app looks there in the background when a chat opens or the window gets the focus, and at each click.
- What is done to a copy is done by the one who holds it (`begin`), so a download, a move and a deletion never meet. What takes long never holds the lock of the record.
- `what_goes` in `src/files/clean.rs` is the only place that decides what is deleted, and `delete` beside it the only one that does it. Nothing else deletes a copy, and nothing at all deletes in the downloads. It decides for each file alone, so that none takes its neighbours with it. Only files in folders that the app has made go, no link is followed, and what was written or opened in the last 10 minutes stays. A folder goes only when it is empty, with `remove_dir`, and not while a file is on its way there.
- A new copy is in the record on the disk before it has its name, or it isn't opened: `Copies::note_copy`. Without a record, one that the user edited would go with its age. Any other write of the record can be lost: `store::save_copies`.
- The copies of a chat or group are in one folder, `files/<id>`, that of the chat that opened the file first. Another chat that shows the file has it from there. If the name is taken, it is `a (2).txt`, and nothing is ever replaced: `move_to_free`.
- The id comes from a server. It is the name of the folder only if it is harmless, and no other chat with the same id has that folder. Any other name ends with a dot and a hash: `chat_folder` in `src/files/place.rs`. Neither it nor `Source::id` must ever change, or all copies become unknown.
- The folder is computed, and never read from the record. The record has only the id of the chat and the name of the file, and that has to be the one that the app would choose, maybe with a number (`Spot::is_for`). Two entries never have the same place. If a record says so, neither has one.
- If Hermes goes on with a chat under another id, its files stay where they are. New ones go to the folder of the new id, once the chat is opened under it.
- A copy whose size or time of change isn't that of the download was edited, and it only goes with “Clear now”, and only if the user ticks that. The same goes for any file in the folder of a chat that the record doesn't know, and for a copy with something beside it that has a similar name (`is_beside`), such as `a.jpg~` or `a.png` to `a.jpg`. What file managers leave in each folder says nothing (`is_litter`).
- The app remembers in `files-folders.json` which folders it has made, so that the settings still count what is left there after the chat is gone.
- Earlier versions had a folder for each file, with 16 hexadecimal digits. `src/files/gather.rs` moves their copies to the folders of the chats, a moment after the start. The record has the new place first, and a file at the old place counts until it is moved. What isn't in the record, has something beside it, was opened just now or has no chat stays there, and there the old rule holds: what the record doesn't know goes by its age.
- An earlier version drops the places from the record, and deletes nothing in the new folders. After it, unchanged copies are found again by their size and time.
- Before that, the folder of a group's file had the id that Hermes gave it, in no fixed form. The app can't tell such a folder from something else, so it stays.
- “Clear now” always asks. The question counts only what goes, names the edited files, and says that saved ones stay. Exactly what it counted is deleted, and what changed or came since stays: `Clearing` in `src/files/clean.rs`.
- After “Save”, a program can still have the copy open and write to its old place. So its name and its folder are kept for it, for as long as an opened file stays. If a file comes back, it is newer than the saved one: “Open” opens it, “Save” is there again and gives it a name of its own, and it counts as edited.
- What the user attached is his own file, and is never recorded, moved or deleted: `RemoteFile::own`.

## A sound

- The box of a sound has “Play”, which becomes “Stop”, first in its row: `src/files/sound.rs`. It plays with the program that reading aloud uses, and only for what that reads (`refs::is_sound`): not `m4a`. Without the program, there is no “Play”.
- It takes the one copy, as “Open” does, and counts as opening it. While it is downloaded for this, “Stop” ends the download. The program gets the file open, so “Save” can move it while it plays.
- There is one sound in the app, also with the microphone and the voice: `voice::take_for_sound`. It ends with the tab of its chat or group, and with the app.
- The time is shown with the length only where the header says it (`src/files/length.rs`). It is never guessed.
- A video has no “Play”: only the sign of a video on “Open”.

## The menu of a file

- A right click on a picture or on the box of a file has one menu, in chats and groups alike: `src/files/menu.rs`. `entries` decides what is in it: what can never work isn't there, and what can't be done just now is disabled. A chat and a group only say what they know of the file (`Facts`), and do what was chosen.
- The menu is kept under the name of its box, so that has the chat or group, the message and the file in it.
- “Show in folder” shows the file where it is: with the saved ones, or in the folder of the chat, where it is downloaded first if it isn't here. This counts as opening it. For the user's own file, it is the folder where he has it.
- An image on the web is copied or saved only after the user loaded it, and only then is its address in the record.

## Copying a file

- “Copy” gives the original and never the picture that is drawn: its bytes, and the file with its name. It takes the one copy that there is, as “Open” does, and reads it while it holds it (`Copies::use_file`), off the UI thread.
- Other programs ask for the file long after that. So copying counts as opening: the copy stays in the cache for as long as one that was opened. The rules of what is deleted know nothing of the clipboard, so after “Clear now”, or once its last chat is gone, a file manager finds nothing any more. A picture is still in memory then.
- “Save” moves the copy away from where the clipboard says that it is. So the clipboard gets the new place, if it still has this file: `follow` in `src/files/clip.rs`.
- The desktop takes something for the clipboard only from the window that the user is in, only after a click that is newer than what was copied last, and it doesn't say when it refuses. So `give` looks whether it is there, and says “Copied” only then.
- A file is offered without any text, not even its path. Programs that see a text paste it instead of the picture.
- The app reads its own item back with both parts, and attaches it once: `from_clipboard` in `src/attachment.rs`.
- What the clipboard takes depends on the system (`Takes`), and “Copy” is only there where it works. On Wayland that is all, with our copy of `gpui_platform_linux`. GPUI writes only text on X11. On macOS and Windows it writes no files, and on macOS a picture only if nothing else is with it.
