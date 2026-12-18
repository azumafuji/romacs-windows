# Bundled fonts

Fonts Romacs ships and registers at startup (`crates/romacs-vm-gui/src/fonts.rs`).

| Font | Holds | Source | Licence |
|---|---|---|---|
| `Iosevka-Regular.ttf` (Iosevka, regular) | The default face's font (`lisp/romacs/session/romacs-startup.el`), hinted, normal width | Iosevka 34.9.1, unchanged from `https://github.com/be5invis/Iosevka/releases/download/v34.9.1/PkgTTF-Iosevka-34.9.1.zip` (SHA-256 `7a77a3dfa0e2d713a8920a30624863e23df2867a1f55a5e3d6d23dad07c14c65`); this file's SHA-256 `1ba24b81d82df65a68c9d0bb44bda306fdcdb5d7763afe89b0dea29ea827d1a2` | SIL OFL 1.1, Copyright (c) 2015-2026 Renzhi Li (`Iosevka-LICENSE.md`, from the v34.9.1 tag) |
| `Iosevka-Bold.ttf` (Iosevka, bold) | The default face's font (`lisp/romacs/session/romacs-startup.el`), hinted, normal width | Iosevka 34.9.1, unchanged from `https://github.com/be5invis/Iosevka/releases/download/v34.9.1/PkgTTF-Iosevka-34.9.1.zip` (SHA-256 `7a77a3dfa0e2d713a8920a30624863e23df2867a1f55a5e3d6d23dad07c14c65`); this file's SHA-256 `1988973571c96725d240c97bd2131b5deecdedfc537ffd30e11aff6ec0286488` | SIL OFL 1.1, Copyright (c) 2015-2026 Renzhi Li (`Iosevka-LICENSE.md`, from the v34.9.1 tag) |
| `Iosevka-Italic.ttf` (Iosevka, italic) | The default face's font (`lisp/romacs/session/romacs-startup.el`), hinted, normal width | Iosevka 34.9.1, unchanged from `https://github.com/be5invis/Iosevka/releases/download/v34.9.1/PkgTTF-Iosevka-34.9.1.zip` (SHA-256 `7a77a3dfa0e2d713a8920a30624863e23df2867a1f55a5e3d6d23dad07c14c65`); this file's SHA-256 `8bb76fdd0bda08193781e9f1703e4021d3afca6b48a3e7bbb61b699efe989115` | SIL OFL 1.1, Copyright (c) 2015-2026 Renzhi Li (`Iosevka-LICENSE.md`, from the v34.9.1 tag) |
| `Iosevka-BoldItalic.ttf` (Iosevka, bold italic) | The default face's font (`lisp/romacs/session/romacs-startup.el`), hinted, normal width | Iosevka 34.9.1, unchanged from `https://github.com/be5invis/Iosevka/releases/download/v34.9.1/PkgTTF-Iosevka-34.9.1.zip` (SHA-256 `7a77a3dfa0e2d713a8920a30624863e23df2867a1f55a5e3d6d23dad07c14c65`); this file's SHA-256 `13579582b40296b7b79200c3d419d99de2c8b1ef051ec92c9fbc1df841991bec` | SIL OFL 1.1, Copyright (c) 2015-2026 Renzhi Li (`Iosevka-LICENSE.md`, from the v34.9.1 tag) |

Romacs Icons, Romacs's icons (each one text column wide), is not a file
here: `crates/romacs-icon-font` builds it from `assets/icons` when the
binary builds, the binary holds it, and the GUI writes it to Romacs's
cache for Fontconfig at startup. Its glyphs are every glyph of Symbols
Nerd Font Mono 3.4.0 (Nerd Fonts), at their Private Use codepoints and
under Nerd Fonts' names (`assets/icons/glyphnames.json`), and the
Romacs mark's R at U+FE038; `assets/icons/sources.txt` records the
upstream files' SHA-256. It is SIL OFL 1.1 as a Modified Version of
Symbols Nerd Font (`OFL.txt`), each glyph set under its own licence as
well (`assets/icons/LICENSE`, `assets/icons/LICENSE-Apache-2.0.txt`).

`tools/check-derived` checks that every font here is the upstream file
`sources.json` records, by SHA-256 (`tools/lib/bundled_fonts.py`).

Iosevka is the default variant, not Term or Fixed: it draws `…`, the
arrows and a few other symbols two cells wide, which Romacs's own
truncation and layer code assumes. Upgrading it is deliberate and rare:
the four files are 47.7 MB, about 14 MB in Git's packs, and every
version stays in the history. Take the new release's `PkgTTF-Iosevka`
archive, check it against the release's `SHA-256.txt`, and update the
files, `Iosevka-LICENSE.md`, `sources.json` and the rows above together.

Romacs registers these files for itself only, as Fontconfig application
fonts (`crates/romacs-vm-gui/src/fonts.rs`), and installs nothing into
the user's or the system's font directories. Where the system has an
Iosevka of its own, the bundled face wins a tie with it. Emoji are not bundled: they come
from the system's colour emoji font, which the display draws (COLR, SVG
and bitmap glyphs).
