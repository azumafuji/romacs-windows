import RomacsDisplay.Cutoff
import RomacsDisplay.CutoffProofs

open RomacsDisplay

-- A peer's second discard must preserve the earliest protected stamp.
#guard keep ([[2,1,2], [2]].foldl discard {}) true (some 2) 1
-- Reserving again cannot recover keys dropped between prompts.
#guard !keep ([[2], [], [2]].foldl discard {}) false (some 2) 1
#guard keep ([[2], [], [2]].foldl discard {}) false (some 2) 3
-- An untargeted key is distinct from a system event.
#guard !keep (discard {} [1]) true (some 0) 0
#guard keep (discard {} [0]) true (some 0) 0
#guard keep (discard {} []) true none 1
