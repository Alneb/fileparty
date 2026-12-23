# The web app on a phone

How `web/` behaves on a phone, why, and how it is tested. Pictures: `docs/img/phone-*.png`.

## Which layout

Two media queries, in `web/src/lib/phone.svelte.js` and repeated in `web/src/app.css` (marked PHONE and
VIEWER) and in the Downloads components. Change them together.

| | Query | What it turns on |
|---|---|---|
| `phone.on` | at most 720 px wide, or a touch screen at most 960 × 500 | header, tabs, sheets, two-line rows |
| `phone.compact` | at most 720 px wide, or a touch screen at most 960 px wide | the viewers' short bar |

A phone on its side is about 850 × 390. It used to get the desktop's layout, whose three bars left about
half the height. Now it has the phone's; "On its side" below.

CSS variables on `.app`: `--foot` (what the bars cover at the bottom), `--rail-l` and `--rail-r` (what is
taken at the left and right: the tabs, the notch), and `--kb` on the page (the height an iPhone's keyboard
covers). What floats over the page uses them instead of its own numbers. `interactive-widget=resizes-content`
in `index.html` makes Android shorten the page for the keyboard, so a dialog's buttons stay above the keys.

## On its side

- An iPhone reports the notch's width (47 to 62 px) at **both** sides, wherever the notch is. The tabs came on
  top of it at the left and the right side stayed empty: about 180 px of 852 were lost.
- `notch()` in `phone.svelte.js` puts the notch's side in `data-notch`, from `window.orientation` (90: at the
  left, 270: at the right), else from which inset is there. Then `--in-l` and `--in-r` are the insets that
  count: 0 on the free side. When the browser does not tell the turn, both count, as before.
- The tabs stand on the notch's side, in the width it takes anyway, and change sides when the phone is turned
  round. Icons only; the words are there for a screen reader. Without a notch: a 56 px column, no band.
- The header is one 46 px line with the count in it, and the pictures' height (`--pic`) comes from the
  screen's, so two rows of tiles show whole. At 852 px there are five columns instead of four.
- The viewer's pictures and videos stay in the middle of the screen, clear of the notch in both turns.
- Settings and the control panel keep their list at the side, because there is room for it.

## Videos

- `.vp` fills the stage, and the picture is fitted inside with `object-fit: contain`. No size is computed
  from the picture, so none can be wrong.
- Before, the player was cut to the picture's shape with `overflow: hidden`. The controls, the speed and
  subtitle menus and the subtitles lived inside that shape: an upright film on a phone held sideways had
  no room for its full-screen button, and the speed menu lost its first lines on a 16:9 film. The size
  used container units that need `:has()`; without it the picture was drawn wider than its box and cut.
- The picture keeps clear of the notch and the home bar (`--st`, `--sr`, `--sb`, `--sl`).
- On its side, the viewer's top bar lies over the picture and leaves with the controls.
- Subtitles go under the picture when there is room there, else over it, above the controls.
- Full screen turns the phone to the picture's shape where the browser allows it (Android). An iPhone
  only gives full screen to the `<video>` itself, with its own controls (`webkitEnterFullscreen`); our
  subtitles are handed to it for that time.
- Thumbnails show the whole frame. A folder of videos has names; only folders of mostly photos are
  shown edge to edge without them.

## The files

- Every entry in the grid is the same tile, on a phone and on a computer, in every size: a 4:3 picture or an
  icon in its place, one line for the name, one for the details. Folders used to be a box with the name
  inside, files a picture with the name below, so no row lined up.
- A picture that arrives, fails or changes never moves anything. While it is on its way the icon is faint.
  A server that is busy (429, 5xx) is asked again when the tile comes back into view, and a file whose date or
  size changed gets a new preview.
- A folder with a picture shows it with a small blue folder in the corner.
- On a phone the ⋯ stands at the end of the details, not on the picture.
- Photos go edge to edge without names only in a folder that has no folders in it.
- Search results have the same previews, and the same way to select, as the list.
- The tabs' own space takes up part of the home bar's, so less stays empty under them.

## Tests

`npm run build`, then `npm run test:phone -- <fileparty binary>`: `web/test/phone-test.mjs` at 360×640,
390×844, 430×932 and 844×390, with touch and the system's bars; the tiles also at 1440×900. It tests `web/dist` in front of any
fileparty binary (`phone-rig.mjs`), so the server need not be built. It needs ffmpeg and Chromium.

Not covered: a real iPhone. Safari's toolbar, its full screen and its keyboard have to be looked at on one.

