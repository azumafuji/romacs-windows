//! Read a capture back into a grid of cells, using only pixels and the font.
//!
//! Extraction knows the font (file, pixel size) and where the text area
//! starts. It does not know what text, colours or cursor to expect: those are
//! read from pixels so that a spec can be compared against what was found,
//! and so that two captures can be compared with each other (pair mode).

use serde::Serialize;

use crate::capture::Capture;
use crate::glyphs::{FontModel, Style, Template};
use crate::spec::Rgb;

/// Largest per-channel distance from the cell background below which a cell
/// counts as blank. Antialiased fringes of a neighbour's overhang stay well
/// under it; the faintest real glyph stroke measured is far above it.
pub const BLANK_INK: u8 = 48;

/// Template search window, pixels each way. Offsets are reported, and the
/// geometry check fails on any that the declaration does not allow.
pub const SEARCH: i32 = 2;

#[derive(Clone, Debug, Serialize)]
pub struct CellRead {
    pub row: usize,
    pub col: usize,
    /// `' '` for a blank cell.
    pub ch: char,
    pub style: Option<Style>,
    pub score: f32,
    /// Best-scoring different character and its score.
    pub runner_up: Option<(char, f32)>,
    pub dx: i32,
    pub dy: i32,
    /// Most frequent colour in the cell.
    pub bg: Rgb,
    /// Median colour where the matched template is solid.
    pub fg: Option<Rgb>,
    pub underline: bool,
    /// Largest per-channel distance of any pixel from `bg`.
    pub ink: u8,
    /// Observed ink mass over the template's own mass, per style of the
    /// read character. Weight is judged from mass, not shape: rasterisers
    /// disagree on stem shape far more than on how much ink a glyph lays.
    pub mass_ratio: Vec<(Style, f32)>,
    /// Index of the matched template in the font model.
    #[serde(skip)]
    pub template: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Grid {
    pub origin: [i32; 2],
    pub cell_w: i32,
    pub line_h: i32,
    pub rows: usize,
    pub cols: usize,
    pub cells: Vec<CellRead>,
}

impl Grid {
    #[must_use]
    pub fn cell(&self, row: usize, col: usize) -> &CellRead {
        &self.cells[row * self.cols + col]
    }

    #[must_use]
    pub fn row_text(&self, row: usize) -> String {
        let s: String = (0..self.cols).map(|c| self.cell(row, c).ch).collect();
        s.trim_end().to_string()
    }
}

/// Most frequent colour.
#[must_use]
pub fn mode_of(px: &[Rgb]) -> Rgb {
    mode(px)
}

fn mode(px: &[Rgb]) -> Rgb {
    let mut counts: Vec<(Rgb, u32)> = Vec::new();
    for &p in px {
        match counts.iter_mut().find(|(c, _)| *c == p) {
            Some((_, n)) => *n += 1,
            None => counts.push((p, 1)),
        }
    }
    counts
        .into_iter()
        .max_by_key(|&(c, n)| (n, c.0))
        .map_or(Rgb([0, 0, 0]), |(c, _)| c)
}

fn sum_dist(a: Rgb, b: Rgb) -> f32 {
    (0..3).map(|i| f32::from(a.0[i].abs_diff(b.0[i]))).sum()
}

struct Obs {
    w: i32,
    h: i32,
    alpha: Vec<f32>,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "pixel counts use the precision of the observed coverage and correlation scores"
)]
fn pixel_count(n: usize) -> f32 {
    n as f32
}

impl Obs {
    fn at(&self, x: i32, y: i32) -> f32 {
        self.alpha[(y * self.w + x).cast_unsigned() as usize]
    }

    fn from_template(model: &FontModel, template: &Template) -> Self {
        let (w, h) = (model.cell_w, model.line_h());
        let mut alpha = vec![0.0; (w * h).cast_unsigned() as usize];
        for j in 0..template.h {
            for i in 0..template.w {
                let (x, y) = (template.x + i, template.y + j);
                if x >= 0 && y >= 0 && x < w && y < h {
                    alpha[(y * w + x).cast_unsigned() as usize] = template.at(i, j);
                }
            }
        }
        Self { w, h, alpha }
    }

    fn moments(&self) -> (f32, f32) {
        let mass: f32 = self.alpha.iter().sum();
        let squares: f32 = self.alpha.iter().map(|a| a * a).sum();
        (mass, squares - mass * mass / pixel_count(self.alpha.len()))
    }

    fn similarity(&self, template: &Template) -> f32 {
        let (mass, variance) = self.moments();
        ncc(self, mass, variance, template, 0, 0)
    }
}

#[derive(Clone, Copy)]
struct Hit {
    t: usize,
    dx: i32,
    dy: i32,
    score: f32,
}

/// Zero-mean normalised cross-correlation of the observation with one
/// template at one offset, over the cell rectangle.
fn ncc(obs: &Obs, so: f32, voo: f32, template: &Template, dx: i32, dy: i32) -> f32 {
    let count = pixel_count(obs.alpha.len());
    let (mut st, mut stt, mut sot) = (0.0f32, 0.0f32, 0.0f32);
    for j in 0..template.h {
        let y = template.y + dy + j;
        if y < 0 || y >= obs.h {
            continue;
        }
        for i in 0..template.w {
            let x = template.x + dx + i;
            if x < 0 || x >= obs.w {
                continue;
            }
            let coverage = template.at(i, j);
            st += coverage;
            stt += coverage * coverage;
            sot += coverage * obs.at(x, y);
        }
    }
    let vtt = stt - st * st / count;
    if vtt <= 1e-6 || voo <= 1e-6 {
        return 0.0;
    }
    (sot - so * st / count) / (voo * vtt).sqrt()
}

impl Hit {
    // Prefer the smaller displacement on a tie, so that an exact placement
    // is never reported as an offset.
    fn beats(self, other: Self) -> bool {
        self.score > other.score + 1e-6
            || ((self.score - other.score).abs() <= 1e-6
                && self.dx.abs() + self.dy.abs() < other.dx.abs() + other.dy.abs())
    }
}

fn classify(o: &Obs, model: &FontModel) -> (Option<Hit>, Option<(char, f32)>) {
    let (so, voo) = o.moments();
    let mut best: Option<Hit> = None;
    // Best score per character, for the runner-up.
    let mut per_char: Vec<(char, f32)> = Vec::new();
    for (ti, t) in model.templates.iter().enumerate() {
        let mut tbest = f32::MIN;
        for dy in -SEARCH..=SEARCH {
            for dx in -SEARCH..=SEARCH {
                let s = ncc(o, so, voo, t, dx, dy);
                let hit = Hit {
                    t: ti,
                    dx,
                    dy,
                    score: s,
                };
                if best.is_none_or(|b| hit.beats(b)) {
                    best = Some(hit);
                }
                tbest = tbest.max(s);
            }
        }
        match per_char.iter_mut().find(|(c, _)| *c == t.ch) {
            Some((_, s)) => *s = s.max(tbest),
            None => per_char.push((t.ch, tbest)),
        }
    }
    let runner = best.and_then(|b| {
        let ch = model.templates[b.t].ch;
        per_char
            .into_iter()
            .filter(|(c, _)| *c != ch)
            .max_by(|a, b| a.1.total_cmp(&b.1))
    });
    (best, runner)
}

fn median(mut v: Vec<u8>) -> u8 {
    v.sort_unstable();
    v[v.len() / 2]
}

/// Read one cell. `x0, y0` is its top-left pixel.
#[must_use]
pub fn read_cell(cap: &Capture, model: &FontModel, x0: i32, y0: i32) -> CellRead {
    read_cell_masked(cap, model, x0, y0, &[])
}

/// Read one cell, ignoring the pixels flagged in `masked` (row-major over the
/// cell; empty means none). Masked pixels are ink a neighbouring glyph
/// legitimately lays into this cell: italic feet, a `%` wider than its
/// advance.
#[must_use]
pub fn read_cell_masked(
    cap: &Capture,
    model: &FontModel,
    x0: i32,
    y0: i32,
    masked: &[bool],
) -> CellRead {
    let (w, h) = (model.cell_w, model.line_h());
    let mut px = Vec::with_capacity((w * h).cast_unsigned() as usize);
    for y in 0..h {
        for x in 0..w {
            px.push(cap.get(x0 + x, y0 + y).unwrap_or(Rgb([0, 0, 0])));
        }
    }
    let bg = mode(&px);
    for (pixel, &ignore) in px.iter_mut().zip(masked) {
        if ignore {
            *pixel = bg;
        }
    }
    let blank = CellRead::blank(&px, bg);
    if blank.ink < BLANK_INK {
        return blank;
    }
    let far = *px
        .iter()
        .max_by(|a, b| sum_dist(**a, bg).total_cmp(&sum_dist(**b, bg)))
        .unwrap_or(&bg);
    let span = sum_dist(far, bg).max(1.0);
    let alpha = px
        .iter()
        .map(|p| (sum_dist(*p, bg) / span).min(1.0))
        .collect();
    read_ink(model, &px, Obs { w, h, alpha }, blank, far)
}

impl CellRead {
    fn blank(px: &[Rgb], bg: Rgb) -> Self {
        Self {
            row: 0,
            col: 0,
            ch: ' ',
            style: None,
            score: 1.0,
            runner_up: None,
            dx: 0,
            dy: 0,
            bg,
            fg: None,
            underline: false,
            ink: px.iter().map(|p| p.dist(bg)).max().unwrap_or(0),
            mass_ratio: Vec::new(),
            template: None,
        }
    }
}

impl Obs {
    // Full-width ink rows at or below the baseline are underline candidates.
    fn line_rows(&self, ascent: i32) -> Vec<i32> {
        let threshold = 0.9 * pixel_count(self.w.cast_unsigned() as usize);
        (ascent..self.h)
            .filter(|&y| {
                pixel_count((0..self.w).filter(|&x| self.at(x, y) >= 0.5).count()) >= threshold
            })
            .collect()
    }

    fn without_rows(&self, rows: &[i32]) -> Self {
        let mut alpha = self.alpha.clone();
        let width = self.w.cast_unsigned() as usize;
        for &y in rows {
            let start = y.cast_unsigned() as usize * width;
            alpha[start..start + width].fill(0.0);
        }
        Self {
            w: self.w,
            h: self.h,
            alpha,
        }
    }
}

fn read_ink(model: &FontModel, px: &[Rgb], plain: Obs, blank: CellRead, far: Rgb) -> CellRead {
    let (mut hit, mut runner) = classify(&plain, model);
    let mut obs = plain;
    let mut line_rows = obs.line_rows(model.ascent);
    if !line_rows.is_empty() {
        let masked = obs.without_rows(&line_rows);
        let rest = masked.alpha.iter().fold(0.0f32, |m, &a| m.max(a));
        if rest < 0.2 {
            // A lone line is an underscore only when its template explains it
            // at its own position. Otherwise it is an underlined blank.
            if !hit.is_some_and(|h| model.templates[h.t].ch == '_' && h.dy == 0 && h.score >= 0.9) {
                return CellRead {
                    underline: true,
                    fg: Some(median_color(px, &obs.alpha, 0.9)),
                    ..blank
                };
            }
            line_rows.clear();
        } else {
            let (candidate, next) = classify(&masked, model);
            if let (Some(m), Some(p)) = (candidate, hit)
                && m.score > p.score
            {
                hit = candidate;
                runner = next;
                obs = masked;
            } else {
                line_rows.clear();
            }
        }
    }
    let Some(hit) = hit else { return blank };
    let hit = decide_style(&obs, model, hit);
    let template = &model.templates[hit.t];
    CellRead {
        ch: template.ch,
        style: Some(template.style),
        score: hit.score,
        runner_up: runner,
        dx: hit.dx,
        dy: hit.dy,
        fg: Some(foreground(px, &obs, template, hit, &line_rows, blank.bg).unwrap_or(far)),
        underline: !line_rows.is_empty(),
        mass_ratio: mass_ratios(&obs, model, template),
        template: Some(hit.t),
        ..blank
    }
}

fn mass_ratios(obs: &Obs, model: &FontModel, matched: &Template) -> Vec<(Style, f32)> {
    let mass: f32 = obs.alpha.iter().sum();
    model
        .templates
        .iter()
        .filter(|t| t.ch == matched.ch && t.hint == matched.hint)
        .map(|t| (t.style, mass / t.cov.iter().sum::<f32>().max(1e-3)))
        .collect()
}

// Foreground, per channel: the third most extreme value, away from the
// background, over the pixels the matched template covers at least half.
// Per channel, because romacs antialiases by subpixel: a thin black stem
// there is `#500300` in one column and `#000753` in the next, and no
// single pixel is black (measured, corpus-19 `m`). Third, so that one
// stray pixel cannot set the colour.
fn foreground(
    px: &[Rgb],
    obs: &Obs,
    template: &Template,
    hit: Hit,
    line_rows: &[i32],
    bg: Rgb,
) -> Option<Rgb> {
    let mut chans: [Vec<u8>; 3] = Default::default();
    for j in 0..template.h {
        for i in 0..template.w {
            let (x, y) = (template.x + hit.dx + i, template.y + hit.dy + j);
            if x < 0 || y < 0 || x >= obs.w || y >= obs.h || template.at(i, j) < 0.5 {
                continue;
            }
            if line_rows.contains(&y) {
                continue;
            }
            let pixel = px[(y * obs.w + x).cast_unsigned() as usize];
            for (chan, value) in chans.iter_mut().zip(pixel.0) {
                chan.push(value);
            }
        }
    }
    if chans[0].is_empty() {
        return None;
    }
    let mut pick = |c: usize| {
        let v = &mut chans[c];
        v.sort_by_key(|&x| std::cmp::Reverse(x.abs_diff(bg.0[c])));
        v[2.min(v.len() - 1)]
    };
    Some(Rgb([pick(0), pick(1), pick(2)]))
}

/// Pick the style of the already-identified character.
///
/// Slant is a shape difference, so italic is chosen by correlation. Weight is
/// chosen by ink mass: a regular glyph from one rasteriser can correlate
/// better with another rasteriser's bold (measured: GNU PGTK's regular `H`
/// scores 0.917 against the bold template), but bold lays about half as much
/// ink again, and mass survives a change of hinting and gamma.
fn decide_style(o: &Obs, model: &FontModel, hit: Hit) -> Hit {
    let ch = model.templates[hit.t].ch;
    let (so, voo) = o.moments();
    let best_for = |style: Style| -> Option<Hit> {
        let mut b: Option<Hit> = None;
        for (ti, t) in model.templates.iter().enumerate() {
            if t.ch != ch || t.style != style {
                continue;
            }
            for dy in -SEARCH..=SEARCH {
                for dx in -SEARCH..=SEARCH {
                    let s = ncc(o, so, voo, t, dx, dy);
                    let candidate = Hit {
                        t: ti,
                        dx,
                        dy,
                        score: s,
                    };
                    if b.is_none_or(|best| candidate.beats(best)) {
                        b = Some(candidate);
                    }
                }
            }
        }
        b
    };
    let regular = best_for(Style::Regular);
    let bold = best_for(Style::Bold);
    let italic = best_for(Style::Italic);
    let upright = match (regular, bold) {
        (Some(r), Some(b)) => {
            let mass = |ti: usize| model.templates[ti].cov.iter().sum::<f32>().max(1e-3);
            let (lr, lb) = ((so / mass(r.t)).ln().abs(), (so / mass(b.t)).ln().abs());
            if lb < lr { b } else { r }
        }
        (Some(r), None) => r,
        (None, Some(b)) => b,
        (None, None) => hit,
    };
    match italic {
        Some(i) if i.score > upright.score && regular.is_none_or(|r| i.score > r.score) => i,
        _ => upright,
    }
}

fn median_color(px: &[Rgb], alpha: &[f32], min_alpha: f32) -> Rgb {
    let mut ch: [Vec<u8>; 3] = Default::default();
    for (p, a) in px.iter().zip(alpha) {
        if *a >= min_alpha {
            for (chan, v) in ch.iter_mut().zip(p.0) {
                chan.push(v);
            }
        }
    }
    if ch[0].is_empty() {
        return px[0];
    }
    Rgb(ch.map(median))
}

/// Read every whole cell from `origin` to the capture's edges.
#[must_use]
pub fn read_grid(cap: &Capture, model: &FontModel, origin: [i32; 2]) -> Grid {
    read_area(cap, model, origin, 0, None)
}

pub(crate) fn read_area(
    cap: &Capture,
    model: &FontModel,
    origin: [i32; 2],
    fringe: i32,
    columns: Option<usize>,
) -> Grid {
    let fit = |span: i32, step: i32| usize::try_from(span / step).unwrap_or_default();
    let cols =
        columns.unwrap_or_else(|| fit(cap.width.cast_signed() - fringe - origin[0], model.cell_w));
    let rows = fit(cap.height.cast_signed() - origin[1], model.line_h());
    read_grid_sized(cap, model, origin, rows, cols)
}

fn cell_edge(origin: i32, index: usize, step: i32) -> i32 {
    let cells = i32::try_from(index).unwrap_or(i32::MAX);
    origin.saturating_add(cells.saturating_mul(step))
}

impl Grid {
    pub(crate) fn right(&self) -> i32 {
        cell_edge(self.origin[0], self.cols, self.cell_w)
    }

    pub(crate) fn bottom(&self) -> i32 {
        cell_edge(self.origin[1], self.rows, self.line_h)
    }

    pub(crate) fn band(&self, row: usize, height: i32) -> (i32, i32) {
        let start = cell_edge(self.origin[1], row, self.line_h);
        let end = if row < self.rows {
            start + self.line_h
        } else {
            height
        };
        (start, end)
    }
}

/// Read a `rows` x `cols` grid of cells starting at `origin`.
#[must_use]
pub fn read_grid_sized(
    cap: &Capture,
    model: &FontModel,
    origin: [i32; 2],
    rows: usize,
    cols: usize,
) -> Grid {
    let (cw, lh) = (model.cell_w, model.line_h());
    let read = |k: usize, masks: Option<&[Vec<bool>]>| {
        let (r, c) = (k / cols, k % cols);
        let (x, y) = (cell_edge(origin[0], c, cw), cell_edge(origin[1], r, lh));
        let mask = masks.map_or(&[][..], |m| &m[k][..]);
        let mut cell = read_cell_masked(cap, model, x, y, mask);
        cell.row = r;
        cell.col = c;
        cell
    };
    let mut cells = par_map(rows * cols, |k| read(k, None));
    // Second pass: mask what the first pass says the left and right
    // neighbours draw into each cell, dilated one pixel sideways because no
    // two rasterisers agree on the last column of an overhang, and re-read.
    let masks = overhang_masks(&cells, model, rows, cols);
    let todo: Vec<usize> = (0..rows * cols).filter(|&k| !masks[k].is_empty()).collect();
    let reread = par_map(todo.len(), |i| read(todo[i], Some(&masks)));
    for (k, cell) in todo.into_iter().zip(reread) {
        cells[k] = cell;
    }
    Grid {
        origin,
        cell_w: cw,
        line_h: lh,
        rows,
        cols,
        cells,
    }
}

fn overhang_masks(
    first: &[CellRead],
    model: &FontModel,
    rows: usize,
    cols: usize,
) -> Vec<Vec<bool>> {
    let (cw, lh) = (model.cell_w, model.line_h());
    let mut masks = vec![Vec::new(); rows * cols];
    for r in 0..rows {
        for c in 0..cols {
            let mut mask = vec![false; (cw * lh).cast_unsigned() as usize];
            let mut any = false;
            for (n, shift) in [(c.wrapping_sub(1), -cw), (c + 1, cw)] {
                if n >= cols {
                    continue;
                }
                let nb = &first[r * cols + n];
                let Some(ti) = nb.template else { continue };
                let t = &model.templates[ti];
                for j in 0..t.h {
                    for i in 0..t.w {
                        if t.at(i, j) < 0.02 {
                            continue;
                        }
                        let y = t.y + nb.dy + j;
                        let x = t.x + nb.dx + i + shift;
                        for xx in [x - 1, x, x + 1] {
                            if xx >= 0 && xx < cw && y >= 0 && y < lh {
                                mask[(y * cw + xx).cast_unsigned() as usize] = true;
                                any = true;
                            }
                        }
                    }
                }
            }
            if any {
                masks[r * cols + c] = mask;
            }
        }
    }
    masks
}

/// Correlation of two templates of the same style at their own positions,
/// over one cell. 1.0 means the font draws the two characters identically at
/// this size, so no capture can tell them apart.
#[must_use]
pub fn template_similarity(model: &FontModel, a: char, b: char, style: Style) -> Option<f32> {
    let find = |c| {
        model
            .templates
            .iter()
            .find(|t| t.ch == c && t.style == style)
    };
    let (first, second) = (find(a)?, find(b)?);
    Some(Obs::from_template(model, first).similarity(second))
}

/// Similarity at or above which two characters count as drawn alike.
pub const EQUIVALENT: f32 = 0.98;

/// Groups of characters the font draws alike in every style, so that no
/// capture can tell them apart (Latin `A` and Greek `Α`, `o` and `ο`).
#[must_use]
pub fn equivalence_classes(model: &FontModel, alphabet: &[char]) -> Vec<Vec<char>> {
    let mut classes: Vec<Vec<char>> = Vec::new();
    for &c in alphabet {
        match classes.iter_mut().find(|k| chars_alike(model, k[0], c)) {
            Some(k) => k.push(c),
            None => classes.push(vec![c]),
        }
    }
    classes.retain(|k| k.len() > 1);
    classes
}

/// Whether the font draws `a` and `b` alike in every style it has both in.
#[must_use]
pub fn chars_alike(model: &FontModel, a: char, b: char) -> bool {
    if a == b {
        return true;
    }
    let mut compared = false;
    for s in [Style::Regular, Style::Bold, Style::Italic] {
        match (
            template_similarity(model, a, b, s),
            template_similarity(model, b, a, s),
        ) {
            (Some(x), Some(y)) => {
                if x.min(y) < EQUIVALENT {
                    return false;
                }
                compared = true;
            }
            (None, None) => {}
            _ => return false,
        }
    }
    compared
}

/// Whether the font draws `ch` alike in styles `a` and `b`, so that the
/// style cannot be read from pixels (Liberation Mono's italic `=`).
#[must_use]
pub fn styles_alike(model: &FontModel, ch: char, a: Style, b: Style) -> bool {
    let find = |s| {
        model
            .templates
            .iter()
            .find(|t| t.ch == ch && t.style == s && t.hint == crate::glyphs::Hint::Light)
    };
    let (Some(ta), Some(tb)) = (find(a), find(b)) else {
        return false;
    };
    let obs = Obs::from_template(model, ta);
    let mass = |t: &Template| t.cov.iter().sum::<f32>();
    obs.similarity(tb) >= EQUIVALENT && (mass(ta) / mass(tb).max(1e-3) - 1.0).abs() < 0.05
}

/// Map `f` over `0..n` on scoped threads, preserving order. Cells are
/// independent within a pass, so this changes wall time only.
fn par_map<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(8)
        .min(n.max(1));
    let chunk = n.div_ceil(threads.max(1)).max(1);
    let f = &f;
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..n)
            .step_by(chunk)
            .map(|start| {
                s.spawn(move || (start..(start + chunk).min(n)).map(f).collect::<Vec<T>>())
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("cell reader panicked"))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::FontSpec;

    /// An observation every placement scores the same on must report the
    /// exact placement, never an offset: an offset is a geometry failure.
    #[test]
    fn ties_prefer_the_exact_placement() {
        let font = FontSpec {
            family: "Liberation Mono".into(),
            pixel_size: 20,
            regular: "/usr/share/fonts/liberation/LiberationMono-Regular.ttf".into(),
            bold: None,
            italic: None,
            ascent: None,
            descent: None,
            cell_width: None,
        };
        let model = FontModel::load(&font, &['H', 'o']).unwrap();
        let (w, h) = (model.cell_w, model.line_h());
        let flat = Obs {
            w,
            h,
            alpha: vec![0.5; (w * h).cast_unsigned() as usize],
        };
        let (hit, _) = classify(&flat, &model);
        let hit = hit.unwrap();
        assert_eq!((hit.dx, hit.dy), (0, 0));
    }
}
