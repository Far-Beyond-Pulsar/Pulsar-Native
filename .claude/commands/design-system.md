# Design system

How every panel, window and dialog of the Pulsar editor looks and behaves. Load this skill before you add or change
anything that is drawn in the editor, in `crates/editor` or in a plugin's editor crate. The code is
`crates/editor/ui_common/src/chrome.rs` (the pieces) and `crates/editor/ui_common/src/tokens.rs` (the sizes), and the
check is `cargo repo-check design`, part of `just arch`.

The rules come from three questions. Ask them of every change:

1. **Does a thing look like what it does?** A button looks pressable, a disabled one says why, and a click always has
   a visible result. Do not draw a control that does nothing.
2. **Does the same thing look the same everywhere?** Use the shared piece. If it does not fit, change the piece for
   every panel, and do not draw a second version.
3. **Can somebody use it without working it out?** Each control says what it does, in a label or in a tooltip. The
   most likely action comes first and stands out.

## The frame

Build a panel from the pieces in `ui_common::chrome`. Each returns a plain `Div`, so ids, children and handlers go on
as usual. Do not set the height, side padding, background or border of a piece, because that is what makes two docked
panels line up.

| Piece | Height | For |
|---|---|---|
| `chrome::toolbar(cx)` | 40 | the main controls of a panel |
| `chrome::header(cx)` | 32 | the title of a pane or section, or of a panel without a toolbar |
| `chrome::stacked_header(cx)` | grows | a header of several rows, such as a title over a search field |
| `chrome::status_bar(cx)` | 24 | facts at the bottom of a panel |
| `chrome::divider(cx)` | 18 | the line between two groups of controls in a bar |
| `chrome::banner(tone)` | grows | a message across a panel, in the theme colour of its severity |
| `chrome::empty_state(icon, title, next, cx)` | fills | a panel or list with nothing to show |

This is a panel with a toolbar and a message for when it is empty:

```rust
use ui_common::{chrome, tokens};

v_flex()
    .size_full()
    .child(
        chrome::toolbar(cx)
            .child(div().text_base().font_semibold().child("Recordings"))
            .child(chrome::divider(cx))
            .child(
                Button::new("refresh")
                    .ghost()
                    .icon(IconName::Refresh)
                    .tooltip("Refresh"),
            ),
    )
    .child(chrome::empty_state(
        IconName::Activity,
        "No recordings yet",
        "Press Record to make one.",
        cx,
    ))
```

## Spacing

Margins, padding and gaps use the scale (`p_2`, `px_3`, `gap_2`), never `px(..)`. The scale follows the font size
setting, and a fixed number beside it does not. At the default font size of 14, step 1 is 3.5 pixels.

- The side inset of bars, and of the rows below them, is `px_3`.
- The gap between controls is `gap_2`. Between an icon and its own label it is `gap_1`.
- Things that belong together are closer to each other than to the rest.

## Borders, corners and colour

- A border is one pixel in `cx.theme().border`. Use it between panels, and prefer space to a line inside one.
- Corners come from the theme: `.rounded(cx.theme().radius)`.
- Colours come from `cx.theme()`. A severity is `danger`, `warning`, `success` or `info`, and always has an icon or a
  word beside the colour, because some people cannot tell the colours apart.

## Text

| Method | Pixels at the default font size | For |
|---|---|---|
| `text_xs` | 10.5 | dense rows, captions, status bars |
| `text_sm` | 12.25 | body text and controls |
| `text_base` | 14 | the title of a panel |
| `text_lg` | 15.75 | the title of a window or a dialog, and a figure to read at a glance |

There are no other sizes. Titles are semibold, the selected item is medium, and nothing is bold. Numbers in columns,
paths, addresses and code use `tokens::MONO`.

## Icons

| Size | Pixels at the default font size | For |
|---|---|---|
| `tokens::ICON_ROW` | 12 | a dense row |
| `tokens::ICON_BUTTON` | 14 | a button or a field |
| `tokens::ICON_BAR` | 16 | an icon standing alone in a toolbar |
| `tokens::ICON_LARGE` | 28 | the one icon of an empty panel or a dialog |

`Button::icon` sizes its icon with the button, so give it a size only when it must differ. The crates that
`ui_common` itself uses, such as `ui_shell`, take the library's `.small()` and `.medium()` instead.

One meaning has one icon:

| Meaning | Icon |
|---|---|
| Warning or conflict | `TriangleAlert` |
| Error | `CircleX` |
| Close, dismiss, clear | `Close` |
| Hidden | `EyeOff` |
| Refresh, retry | `Refresh` |
| Delete | `Trash` |

Before you give an icon a new meaning, search for its other uses. An icon-only button always has a tooltip that starts
with a verb.

## Words

- A button says what it does ("Create scene"), not "OK".
- An empty panel says what is missing, and then what to do about it.
- An error says what happened and what to do next.

## The check

`cargo repo-check design` counts what breaks the rules on text sizes, bold, fonts, icons, icon sizes, fixed spacing and
tooltips in `crates/editor`. `architecture/design-allowed.txt` lists the older cases that are left. A new one fails.
After you fix some, run `cargo repo-check design --update` to lower the counts. Do not raise a count to get a change
through.

The check cannot see a hand-made toolbar, a colour that is not from the theme or unclear words. Before you finish, look
at the panel in the editor beside another panel, in a light and a dark theme.

## Changing the system

A change to a piece, a size or an icon's meaning changes every panel. Ask the person you work for before you change
typography or icons. Then change `chrome.rs` or `tokens.rs`, this page and the check together.

## Known limits

- The check does not read plugins, which are their own repositories. The rules hold there as well.
- Text painted on a canvas and the byte grid of the scene inspector have sizes in pixels, because their columns are
  measured in pixels.
