# REFACTOR — the web UI in Atlas's style (session 014, 2026-12-05)

## Why
Session 013 copied only Atlas's colour tokens; the user: *"i dont know what you took away from
atlas but not much"*. Asked how far to go, they chose **surfaces only — keep the layout, take the
shapes and the general vibe — except settings, which should change too**, and named what must be
captured: **quiet, borderless calm** and **a status bar**. After the first pass: *"too soft now, i
liked the sharp separators … just want sharper borders like in atlas"* → 1 px hairlines came back.
Then: *"do a light, dark and in the middle themes"* → dim; *"the admin settings still need some
work"* → the control panel got the same treatment.

## Before → after
| Piece | Before | After |
|---|---|---|
| Tokens (`web/src/app.css`) | Atlas colours only | + `--bg-app`, `--bg-pane`, `--card-bg`, `--bg-hover/-active`, `--shadow-card/-pop`, `--ease`, `--tag-bg`; radius 10/6 |
| Bars, tree | translucent top bar, soft lines | sidebar fill (`--bg-app`) with 1 px hairlines; the listing pane one step lighter (`--bg-pane`) |
| Cards, chips, buttons | bordered, accent outline on hover, pill chips | hairline edge, fill-based hover with a soft shadow; chips are 6 px washes; buttons keep their shape |
| Settings (`SettingsDialog.svelte`) | chip rows in one long list | Atlas settings: areas column with icon tiles + changed counts, one page per area, switches / segmented controls / dropdowns, per-row reset, search across areas |
| Preferences | scattered localStorage keys (`cpp-view`, `cpp-dots`, `cpp-vau`, `cpp-comic-*`) | one validated store (`settings.svelte.js`, migrated once), self-persisting; new `tileSize`, new `dim` theme |
| Status bar (`StatusBar.svelte`) | — (free space in the top bar) | 26 px: counts, size, selection, upload progress, failures, free space, user |
| Search form (`SearchForm.svelte`) | every field at once | one main field; the rest under "more filters" as label/control rows |
| Control panel (`ControlPanel.svelte`) | chip tabs + one long overview page | areas column (you: Activity, Account, Shares, Recent uploads, API tokens; admins: Server, IdP cache), one page each, cards; indexing as stat tiles |

## Watch out for
- **Global class names in app.css** (`.state`, `.group`, `.seg`, `.name`, `.spacer`) leak into
  components that reuse those words: `.state` gave a settings row 4 rem of padding. The dialogs
  prefix their classes (`st-`, `cp-`).
- **Light mode cards** need `--card-bg` (not `--bg-elev`, which is white on the white pane).
- **dim** must set every token the dark palette sets (`:root[data-theme="dim"]`); light-only
  syntax colours fall back to dark ones on purpose.
- The browser smoke suite (`docs/scripts/ui-smoke.sh`) drives the dialogs through helpers
  `stArea/stRow/stClose` and `.cp-navbtn`; keep `st-row` / `st-name` as hooks.
- `web/test/shot-settings.mjs` takes review screenshots (dark/light/dim, settings pages, search
  form, control panel areas, phone) against any running fileparty.

## Verification
Web build clean (one pre-existing PdfViewer a11y warning), `gate.sh js` PASS, ui-smoke **138/0**
on the final build, clippy -D warnings PASS (earlier in the session).

_Updated in session-014 — 2026-12-05._
