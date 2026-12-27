# Colors

Read this before you change a set of colors, what a color is for, or the look of GPUI Kit's widgets.

- To add a set, add it to `Palette` with its values for light and dark. The tests and the settings use all that are in `Palette::ALL`. A set has values only: what a color is for, and how widgets, tags and code get theirs, is the same in all of them.
- Look at each change of colors in all sets, light and dark.
- `highlight` is for areas and stars, never for text, since it can't be read in light mode. Text on it has the color `on_highlight()`.
- Text needs a contrast of at least 4.5 to what is behind it, also in tags, code, buttons that are pressed and what a search found. On the chat and the list, `text` needs 10 and `muted` 6. On a row that is chosen or under the pointer, `text` needs 8, and on code 9.
- Areas have to be told apart: `panel` needs 1.06 to `background`, `raised` 1.2 to `background`, `hover` 1.2 to `panel`, and `border` 1.4 to `background`.
- The 16 colors of a terminal are made from those of the set: `Theme::ink`. Each needs 4.5 on the background, and `Theme::letter` sees to it on all other areas.
- GPUI Kit's widgets get their colors in `Theme::install`. If one of them has a strange color, fix it there.
