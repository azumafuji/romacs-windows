import RomacsLayout.Grid

open RomacsLayout.Grid

private def record (w rows head start : Nat) (lines : Lines) : IO Unit := do
  let first := match lines with | .last n | .more n _ => n
  let (second, tail) := match lines with
    | .more _ (.more b (.last c)) => (b, c)
    | _ => (0, 0)
  let count := match lines with | .last _ => 1 | _ => 3
  let (l, r) := (project w rows head start lines).getD (0, 0)
  IO.println s!"{w} {rows} {head} {start} {count} {first} {second} {tail} {l} {r}"

def main : IO Unit := do
  for w in [1, 2, 7, 31] do
    for rows in [1, 2, 5, 20] do
      for head in [0, 4] do
        for start in [0, w - 1, w, 2 * w, 17 * w + 1].eraseDups do
          for first in [0, 1, w - 1, w, w + 1, 2 * w, 50 * w].eraseDups do
            record w rows head start (.last first)
            for second in [0, 1, w, 4 * w, 4 * w + 1, 80 * w].eraseDups do
              for tail in [0, 1, w, 100 * w].eraseDups do
                record w rows head start (.more first (.more second (.last tail)))
