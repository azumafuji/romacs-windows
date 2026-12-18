# lisp/romacs/ui

Romacs's native UI layer: pane chrome, child-frame layers, floating popups,
themes and face roles, live key hints, lists, foldable sections, icons, and
the in-buffer UI kit.  Full UI language and `7+1` surface contract: `doc/ui.org`.

## Boundary

- Chrome, themes, icons & menus: `lisp/romacs/ui/romacs-faces.el`, `lisp/romacs/ui/romacs-chrome.el`,
  `lisp/romacs/ui/romacs-pane-header.el` (tab lines, no mode lines), `lisp/romacs/ui/themes/romacs-theme.el`,
  `lisp/romacs/ui/themes/romacs-theme-roles.el`, `lisp/romacs/ui/icons/`, `lisp/romacs/ui/menus/`.
- Layers & popups: `lisp/romacs/ui/romacs-layer.el` (glass, toasts, workspace window),
  `lisp/romacs/ui/romacs-floater.el` (kinds, focus, hide seam, key-taking),
  `lisp/romacs/ui/romacs-popup.el` (menus, hints, cards, drawers), `lisp/romacs/ui/romacs-popup-view.el`,
  `lisp/romacs/ui/romacs-input.el`.
- Buffer UI: `lisp/romacs/ui/romacs-key-hint.el`, `lisp/romacs/ui/romacs-list.el`, `lisp/romacs/ui/romacs-sections.el`,
  `lisp/romacs/ui/romacs-grid.el`, `lisp/romacs/ui/romacs-truncate.el`, `lisp/romacs/ui/romacs-working.el`.
- In-buffer kit: `lisp/romacs/ui/romacs-ui.el`, `lisp/romacs/ui/romacs-ui-faces.el`,
  `lisp/romacs/ui/romacs-ui-motion.el`, `lisp/romacs/ui/romacs-ui-showcase.el`.
- Reusable UI only; never imports domains (`lisp/romacs/agents/`, `lisp/packages/gnosis/`,
  `lisp/mail/`, `lisp/romacs/browser/`, `lisp/romacs/search/`).

## Contracts

- Workspace buffers stay pure read-only views; transient prompts, menus, and
  inputs live in child-frame layers and never split or resize root windows.
- `7+1` floating surfaces: 7 non-focusing menu kinds and 1 focusable `input`,
  all tagged `romacs-popup-kind`, share `romacs-floater-hide-frame`, logical
  focus and `romacs-layer-workspace-window`.
- Theme face roles only (zero raw hex), live key hints; derived faces update on
  `romacs-chrome-faces-functions` and floor contrast against their own realized
  background (`romacs-color-legible`, `romacs-theme-roles-floors`).
- Rules are `(space ... :rule STYLE)` stretches in a foreground-only face;
  animated kinds anchor on a real character the kit inserted, never a stretch.
- `romacs-layer-glass` nil falls back to a 1px child frame (single-line
  `romacs-input`: `read-string`); `--batch` skips frames.

## Tests

- Focused ERT: `make check-romacs-input`, `make check-romacs-popup`,
  `make check-romacs-key-hint`, `make check-romacs-list`, `make check-romacs-sections`,
  `make check-romacs-ui`, `make check-romacs-ui-motion`.
- Look: `romacs-ui-showcase` in `tools/romacs-headless` across themes.

## Traps

- `lisp/romacs/ui/romacs-layer.el` must not grow. Add floater mechanisms to `lisp/romacs/ui/romacs-floater.el`.
- Window-anchored layers derive frame, metrics and clamp rect from the anchor
  window's root frame, decide focus by `romacs-floater-focused-frame`, and hide
  their frame regardless of selection.
- Fringeless layers reserve a trailing column (`romacs-layer-display-table`);
  keep window-tracking hooks while any session needs tracking (visible input,
  visible or pending pill), removing them only when none remain.
- The display's kind parser takes face symbols and natural epochs, at exact arity.

## Decisions

- One floating input (`romacs-input`) replaces per-package child frames.
