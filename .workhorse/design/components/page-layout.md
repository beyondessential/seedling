---
title: Page layout
---
# Page layout

**Source:** `components/ProtectedRoute.tsx`, `components/Sidebar.tsx`, `components/ShellsSidebar.tsx`, `routes/AppDetail.tsx` (`Section`)
· **Preview:** [`./page-layout.html`](./page-layout.html)

```
flex row, height 100vh                            (a column below md, with the bar on top)
 ├ aside           240px, grey.100 (light), grey.900 (dark), right border divider
 │   ├ 🌱 + "Seedling" (h6, 700, -0.5px, primary.main)  → /     · sessions IconButton small → /keys
 │   ├ host name (body2, monospace, text.secondary)
 │   ├ nav, flex 1, overflow auto, p 1
 │   │   └ section ButtonBase (body1, 500, min-height 36px) · count pill · ExpandMore
 │   │       └ page links (body2, pl 1.5 + 2) · count pill at the right
 │   ├ "counts unavailable" · "Reconnecting…" chips      (only when there is one to show)
 │   └ safety mode band, min-height 48px, top border divider
 ├ ShellsSidebar   outlined square Paper, #1e1e1e, default 600px, drag 300–1400px   (while shells are open)
 └ main            flex 1, overflow auto
     └ Box sx={{ p: 3, maxWidth: 900 | 960 | 1100 | 1400, mx: "auto" }}

Below md, in place of the aside
header, 48px, same tint, bottom border divider
 └ menu IconButton → drawer, 256px, holding the aside's content
   wordmark · flex spacer · Faults and its count (only when there are faults) · safety mode
```

A page added to the console goes in `src/lib/navigation.ts`, which the sidebar and its tests read.

## Page header

```
Box display flex, alignItems center, gap 1, mb 2
  Typography h5, flexGrow 1        page title
  IconButton Refresh (tooltip)     optional
  SolidActionButton size small     primary action, last
Typography body2 text.secondary mb 2    optional intro
```

Detail and editor pages put a breadcrumb in place of the title: parent links in `body2` `text.secondary`, `/` separators in `text.disabled`, the current item in `body2`, then the actions.
The app detail page puts the app name in `h5` on the row below, with its status chip, priority control and `gen N` caption.

## Sections

- **List pages** with several tables head each with `Typography subtitle1 sx={{ fontWeight: 600, mb: 1 }}`, an optional `caption` explanation, then the table; sections stack with `Stack spacing={4}`.
- **The app detail page** stacks `Section`s, each an `h6` title row with an optional action at the right, separated by `Divider`s, in `Stack spacing={3}`.
- **Settings** that belong together sit in `Paper variant="outlined" sx={{ p: 2 }}`.

## Do / don't

- ✅ Choose the container width from the four in use.
- ✅ Title a page as the sidebar names it.
- ✅ Put the primary action last in the header row.
- ❌ Don't add a page-level banner for state the sidebar already shows (safety mode, faults, reconnecting).
- ❌ Don't use `Container`; the authenticated pages centre a `Box` with a `maxWidth`.
