# Diagrams, formulas and note boxes

Read this before you change what is drawn in an answer of Hermes, or how.

## What is drawn

- A block with the language `mermaid` is a diagram (merman). `$$…$$`, `\[…\]` and a block with `math` or `latex` are a formula on a line of its own, and `$…$` and `\(…\)` one in the line (RaTeX). A quote that starts with `[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]` or `[!CAUTION]` is a box. Any other word leaves it a quote.
- What isn't sure is text: money, names like `$PATH`, and all code. The rules are those of the official app (`markdown-preprocess.ts`), and its cases are tests in `src/drawings/formula.rs`. A new rule comes with its cases.
- GPUI Kit reads the Markdown and asks the plugin `Find` for each block and formula. `formula::prepared` only changes the text that GPUI Kit gets, such as `\(x\)` to `$x$`. Copy, a quote, the search and a saved chat have what Hermes wrote.

## If it can't be drawn

- `Find` takes a block only once its drawing is there. Until then, and if it fails, GPUI Kit shows the source like any other code or text. So there is never an empty place, a loader or an error for a drawing.
- A block that Hermes still writes is code until its last line has come: `is_closed`.
- An answer can say anything, so a source is limited in length, a drawing in time and size (the constants in `src/drawings/draw.rs`), and each is drawn in a thread of its own with much stack. A thread that doesn't end in time is left alone, and after three of them nothing more of its kind is drawn: `src/drawings/worker.rs`. What failed once isn't tried again.
- A drawing never reads a file or an address, also not for a picture or a font that it names. A test checks it.
- merman and RaTeX are pinned with `=`. For a new version, run the tests with the hostile and the random sources, and look at `draw_files` in `src/drawings/draw.rs`, which draws a folder of sources. Never take the features `layout-elk` and `layout-mermaid-legacy` of merman: they have another license (EPL).

## How it looks

- All colors come from `Theme`, by `colors` in `src/drawings/draw.rs`. A box that the source itself paints gets black or white text, since the source only knows one mode.
- The size of a drawing is in sizes of the text, so that it grows with it. It is never larger than that, gets smaller to fit the column, and a diagram is at most 70 % as high as the window. A click shows it large.
- The picture is made for the pixels of the screen. After a change of the colors or the width, the old one stays until the new one is there.
- A formula in the line stands on the baseline of the text, and has its color.
- The buttons “Copy” and “Show code” are above the diagram and take no space.

## How it stays fast

- Drawing is done outside of the UI thread, once for each source and look, and the same source in two chats has one drawing. The memory for them has a limit.
- A text is formatted again only if one of its own drawings changed: `Drawn::extensions`. Without that, each finished drawing would format all texts that can be seen.
- A chat opens once its drawings are there, but waits for `MAX_FORMATTING` at most. The replies above the view are formatted before the user gets there, so nothing moves while scrolling.
- Any new place that draws Markdown of Hermes uses `reply_text`, or `drawings::markdown` if it keeps no state.
