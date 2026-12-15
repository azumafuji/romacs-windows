import RomacsDisplay.Cutoff

/-!
Run by the optional Rust test in `tests/input_oracle.rs`. Each line lists
one discard history (a dash for no reservations) and the model's answers
in root, generation, ingress/queue order. The empty history has no fields
before the answers.
-/

open RomacsDisplay

private def choices : List (List Root) :=
  [[], [0], [1], [2], [0,1], [0,2], [1,2], [0,1,2], [2,1,2]]

private def answers (s : Cutoff) : String := Id.run do
  let mut bits := ""
  for r in [some 0, some 1, some 2, none] do
    for g in [:s.generation + 2] do
      for queued in [false, true] do
        bits := bits.push (if keep s queued r g then '1' else '0')
  return bits

private def emit (s : Cutoff) (history : String) : Nat → IO Unit
  | 0 => IO.println (history ++ answers s)
  | n+1 => do
    IO.println (history ++ answers s)
    for roots in choices do
      let code := if roots.isEmpty then "-" else String.join (roots.map toString)
      emit (discard s roots) (history ++ code ++ " ") n

def main : IO Unit := emit {} "" 4
