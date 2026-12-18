//! Frames the romacs-logo crate draws, for Lisp's still frames:
//! `romacs--logo-frame`, the Romacs mark and wordmark in braille cells
//! (lisp/romacs/ui/romacs-landing.el).
use super::leaf_scalars::number;
use super::{Fault, Value};

// The logo's frame, COLS by ROWS cells joined by newlines, for cells
// CELL-ASPECT as wide as high, TIME seconds into its motion (0 when
// nil): each lit cell's `face' is (:foreground "#RRGGBB").  Signals
// `args-out-of-range' outside 1..400 columns, 1..200 rows or a cell
// aspect in (0, 2].
defsubr! { name = "romacs--logo-frame", gnu = "romacs:logo", effect = Reads,
fn romacs_logo_frame(cx, cols: Value, rows: Value, cell_aspect: Value; optional time: Value) {
    let count = |v: Value| v.integer_value().map(|n| usize::try_from(n).unwrap_or(0)).ok_or_else(|| Fault::Wrong("integerp", v));
    let view = romacs_logo::View { cols: count(cols)?, rows: count(rows)?, cell_aspect: number(cx, cell_aspect)? };
    if !view.valid() { return Err(Fault::Range(cols, rows)); }
    let time = if time == Value::NIL { 0.0 } else { number(cx, time)? };
    let cells = romacs_logo::frame(view, time);
    let text = romacs_logo::text(&cells, view.cols);
    // Runs of one colour, in byte offsets of TEXT.
    let mut runs: Vec<(std::ops::Range<usize>, u32)> = vec![];
    let mut at = 0;
    for (i, &(c, colour)) in cells.iter().enumerate() {
        if i > 0 && i % view.cols == 0 { at += 1; }
        let end = at + c.len_utf8();
        if let Some(colour) = colour {
            match runs.last_mut() {
                Some((range, last)) if *last == colour && range.end == at => range.end = end,
                _ => runs.push((at..end, colour)),
            }
        }
        at = end;
    }
    let foreground = cx.intern(":foreground");
    let mut palette = std::collections::BTreeMap::new();
    let spans: Vec<_> = runs.into_iter().map(|(range, colour)| {
        let face = palette.entry(colour).or_insert_with(|| {
            let hex = cx.string(&format!("#{colour:06x}"));
            cx.list(&[foreground, hex])
        });
        (range, *face)
    }).collect();
    Ok(cx.faced_text(text, &spans))
}}

#[cfg(test)]
mod tests {
    #[test]
    fn logo_spans_keep_colours_and_reuse_faces_across_rows() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let text = vm.eval_source_raw("(romacs--logo-frame 28 8 0.5 0.75)")?;
        let face = vm.intern("face");
        let view = romacs_logo::View { cols: 28, rows: 8, cell_aspect: 0.5 };
        let cells = romacs_logo::frame(view, 0.75);
        let mut seen = std::collections::BTreeMap::new();
        for (i, &(_, colour)) in cells.iter().enumerate() {
            let at = crate::coordinates::text_count(i + i / view.cols);
            let actual = vm.property_textget(text, at, face).map_err(|_| "missing cell")?;
            if let Some(colour) = colour {
                assert_eq!(vm.display(actual)?, format!(r##"(:foreground "#{colour:06x}")"##));
                assert_eq!(*seen.entry(colour).or_insert(actual), actual);
            } else {
                assert_eq!(actual, crate::Value::NIL);
            }
        }
        assert!(!seen.is_empty());
        Ok(())
    }
}
