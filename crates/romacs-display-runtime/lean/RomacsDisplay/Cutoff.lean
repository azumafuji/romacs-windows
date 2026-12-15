/-!
# Discarding input while other frames wait

The sequential decisions of `InputCutoff` in
`crates/romacs-display-runtime/src/thread_comm/input_delivery.rs`.
Generation 1 is the first real stamp. We assume the u64 counter never
wraps. The queue checks against the generation returned by this discard
before the next discard. Root 0 reserves untargeted user input.
-/

namespace RomacsDisplay

abbrev Root := Nat
abbrev Readers := List (Root × Nat)

structure Cutoff where
  generation : Nat := 1
  readers : Readers := []

/-- Keep the earliest stamp while a reader stays reserved. -/
def reserve (before : Nat) (rs : Readers) (r : Root) : Readers :=
  if (rs.lookup r).isSome then rs else rs ++ [(r, before)]

def discard (s : Cutoff) (roots : List Root) : Cutoff :=
  let retained := s.readers.filter fun entry => decide (entry.1 ∈ roots)
  ⟨s.generation + 1, roots.foldl (reserve s.generation) retained⟩

def protectedBy (rs : Readers) (r : Root) (stamp : Nat) : Bool :=
  rs.any fun p => r == p.1 && (stamp == 0 || decide (p.2 ≤ stamp))

/-- The bridge lets untagged keys through. At the queue a discard removes
them unless their reader is reserved. System events have no user root. -/
def keep (s : Cutoff) (queued : Bool) (root : Option Root) (stamp : Nat) : Bool :=
  match root with
  | none => true
  | some r =>
    (!queued && stamp == 0) || s.generation ≤ stamp || protectedBy s.readers r stamp

end RomacsDisplay
