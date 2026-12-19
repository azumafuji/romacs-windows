/-!
# Visible rows in a fixed cell grid

Arithmetic in `crates/romacs-layout/src/query/cells.rs`. Assume a positive column
count and one byte per cell. Each hard newline ends a visual row and
uses one byte, even on an empty logical line.
Lengths count printable bytes after the anchor, omitting hard newlines.
The last line may be empty. All distances fit the text address space.
A saturated product above that space is indistinguishable from any larger
value when comparing with the remaining text.

No claim here about font metrics, the eligibility of a view, the renderer,
which row contains a particular point or whether a buffer is well encoded.
-/
namespace RomacsLayout.Grid

inductive Lines where
  | last (len : Nat)
  | more (len : Nat) (rest : Lines)
  deriving Repr

def bytes : Lines → Nat
  | .last n => n
  | .more n rest => n + 1 + bytes rest

/-- Drop whole rows strictly before the preceding row. -/
def left (w offset : Nat) := (offset / w - 1) * w

def cost (w n : Nat) := max 1 ((n + w - 1) / w)

/-- Upper bound on the prefix we might need from the current window start.
A hard newline at an exact multiple of the width must be kept. -/
def take (w : Nat) (rows : Nat) : Lines → Nat
  | .last n => min n (rows * w)
  | .more n rest =>
    if rows = 0 then 0
    else if rows * w < n then rows * w
    else n + 1 + take w (rows - cost w n) rest

/-- Which prefix lengths could the glyph walker consume?
Within a line it can stop after any number of bytes, at most w per row.
To pass a hard newline it must spend at least one row, and enough for
the text before the break. It can spend more, e.g. on a partial first row.
This relation uses no rounding, division, grid alignment or greedy choice. -/
def Fits (w r seen : Nat) : Lines → Prop
  | .last n => seen ≤ n ∧ seen ≤ r * w
  | .more n rest =>
    (seen ≤ n ∧ seen ≤ r * w) ∨
    ∃ paid extra, 0 < paid ∧ paid ≤ r ∧ n ≤ paid * w ∧
      seen = n + 1 + extra ∧ Fits w (r - paid) extra rest

/-- Publish only when the prefix or suffix can shrink. An empty tail
never certifies a preceding row. All offsets are absolute bytes. -/
def project (w rows head offset : Nat) (lines : Lines) : Option (Nat × Nat) :=
  if rows = 0 ∨ bytes lines = 0 ∨ offset + bytes lines ≤ w then none
  else
    let l := head + left w offset
    let r := head + offset + take w (rows + 1) lines
    if head < l ∨ r < head + offset + bytes lines then some (l, r)
    else none

end RomacsLayout.Grid
