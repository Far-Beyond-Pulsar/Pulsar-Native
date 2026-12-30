# Design system

Load this before you add or change anything the editor draws, in `crates/editor` or in a plugin's editor crate, however
small. Then read [`docs/public/docs/engine-dev/editor/design-system.md`](../../docs/public/docs/engine-dev/editor/design-system.md):
it has every rule with its reason, the tables of pieces, sizes and icons, and an example panel. That page is the single
source, so do not copy its rules here.

## Before you write

1. Search for a panel that already does something close, and use the same words, icons and order of controls.
2. Take the frame from `ui_common::chrome`: `toolbar`, `header`, `stacked_header`, `status_bar`, `divider`, `banner` and
   `empty_state`. Do not set the height, side padding, background or border of a piece.
3. Take the icon sizes and the number font from `ui_common::tokens`.
4. If a piece does not fit, change the piece for every panel. Do not draw a second version.

## While you write

- Spacing uses the scale (`px_3`, `gap_2`), never `px(..)`.
- Text is `text_xs`, `text_sm`, `text_base` or `text_lg`. Titles are semibold, the selected item is medium, and nothing
  is bold.
- Colours and corners come from `cx.theme()`. A severity has an icon or a word beside its colour.
- One meaning has one icon: `TriangleAlert`, `CircleX`, `Close`, `EyeOff`, `Refresh`, `Trash`.
- An icon-only button has a tooltip. Every control does something you can see.

## Before you finish

1. Run `cargo repo-check design`. Do not raise a count in `architecture/design-allowed.txt`. If you lowered one, run it
   again with `--update`.
2. Look at the panel in the editor beside another panel, in a light and a dark theme, if you may start the editor. If
   you did not look, say so in your report.
3. In a review, look for what the check cannot see: a hand-made toolbar, a colour that is not from the theme, a control
   that does nothing and unclear words.

Ask the person you work for before you change typography or the meaning of an icon. Such a change goes into `chrome.rs`
or `tokens.rs`, the page and the check together.
