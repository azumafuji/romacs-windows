//! GNU fns.c:272, Levenshtein distance in GNU characters or storage bytes.
use super::{Fault, Leaf, Value};

/// Cells of a row between two looks at the cell count.
const RUN: usize = 1 << 16;

defsubr! { name = "string-distance", gnu = "fns.c:272", effect = Pure,
fn string_distance(cx, string1: Value, string2: Value; optional bytecompare: Value) {
    let s1 = cx.string_view(string1)?;
    let s2 = cx.string_view(string2)?;
    let bytes = bytecompare != Value::NIL || (!s1.multibyte && !s2.multibyte);
    let a: Vec<u32> = if bytes { s1.bytes.iter().map(|&b| u32::from(b)).collect() }
        else { s1.chars().collect() };
    let b: Vec<u32> = if bytes { s2.bytes.iter().map(|&b| u32::from(b)).collect() }
        else { s2.chars().collect() };
    let mut column: Vec<usize> = (0..=a.len()).collect();
    // A pure computation: polled about every million cells, between rows
    // and inside a row longer than a run.
    let mut cells = 0usize;
    let mut count = |cx: &mut Leaf<'_>, n: usize| -> std::result::Result<(), Fault> {
        cells += n;
        if cells >= 1 << 20 {
            cells = 0;
            cx.quittable(Leaf::native_poll)?;
        }
        Ok(())
    };
    for (x, &c2) in b.iter().enumerate() {
        column[0] = x + 1;
        if a.len() <= RUN {
            count(cx, a.len())?;
            row_run(&mut column, &a, c2, x);
            continue;
        }
        let (mut lastdiag, mut from) = (x, 0);
        for run in a.chunks(RUN) {
            count(cx, run.len())?;
            lastdiag = row_run(&mut column[from..], run, c2, lastdiag);
            from += run.len();
        }
    }
    Value::integer(column[a.len()] as i64).map_err(Fault::Error)
}}

/// A run of one row's cells: COLUMN from the run's first cell, against
/// RUN's characters and C2, LASTDIAG the diagonal coming in; the one
/// going out.
#[inline]
fn row_run(column: &mut [usize], run: &[u32], c2: u32, mut lastdiag: usize) -> usize {
    for (y, &c1) in run.iter().enumerate() {
        let olddiag = column[y + 1];
        column[y + 1] = (column[y + 1] + 1).min(column[y] + 1)
            .min(lastdiag + usize::from(c1 != c2));
        lastdiag = olddiag;
    }
    lastdiag
}
