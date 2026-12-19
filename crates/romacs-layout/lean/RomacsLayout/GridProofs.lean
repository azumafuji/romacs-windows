import RomacsLayout.Grid

namespace RomacsLayout.Grid

private theorem cost_iff {w n r : Nat} (hw : 0 < w) :
    cost w n ≤ r ↔ 0 < r ∧ n ≤ r * w := by
  unfold cost
  rw [Nat.max_le, ← Nat.lt_succ_iff (m := (n + w - 1) / w), Nat.div_lt_iff_lt_mul hw, Nat.succ_mul]
  omega

theorem aligned {w : Nat} (hw : 0 < w) (offset : Nat) :
    left w offset ≤ offset ∧ offset - left w offset < 2 * w ∧
    left w offset % w = 0 ∧ (w ≤ offset → left w offset + w ≤ offset) := by
  have hm := Nat.mod_lt offset hw
  have hd := Nat.mod_add_div offset w
  rw [Nat.mul_comm w] at hd
  have hz : left w offset % w = 0 := by
    unfold left
    exact Nat.mul_mod_left _ _
  unfold left at *
  rw [Nat.sub_mul, Nat.one_mul] at hz ⊢
  omega

/-- Even when the walker starts part way through a row, we cannot cut
off any byte it could have used within its row budget. -/
private theorem covers_within {w : Nat} (hw : 0 < w) {ls : Lines} {rows budget seen : Nat}
    (h : Fits w rows seen ls) (bound : rows ≤ budget) : seen ≤ take w budget ls := by
  induction ls generalizing rows seen budget with
  | last n =>
    rw [Fits] at h
    rw [take]
    exact Nat.le_min.mpr ⟨h.1, Nat.le_trans h.2 (Nat.mul_le_mul_right w bound)⟩
  | more n rest ih =>
    rw [Fits] at h
    rw [take]
    have room := Nat.mul_le_mul_right w bound
    rcases h with ⟨h₁, h₂⟩ | ⟨paid, extra, hp, hr, hn, rfl, he⟩
    · split
      · subst budget
        have : rows = 0 := by omega
        subst rows
        simpa using h₂
      · split <;> omega
    · have h₁ := Nat.mul_le_mul_right w hr
      have h₂ : cost w n ≤ paid := (cost_iff hw).2 ⟨hp, hn⟩
      rw [ite_eq_right (by omega), ite_eq_right (by omega)]
      exact Nat.add_le_add_left (ih he (by omega)) _

theorem covers {w : Nat} (hw : 0 < w) {ls : Lines} {rows seen : Nat}
    (h : Fits w rows seen ls) : seen ≤ take w rows ls :=
  covers_within hw h (Nat.le_refl rows)

/-- Only prices paid in actual cells and hard line breaks count. -/
theorem bounded {w : Nat} (hw : 0 < w) (rows : Nat) (ls : Lines) :
    take w rows ls ≤ bytes ls ∧ take w rows ls ≤ rows * (w + 1) := by
  induction ls generalizing rows with
  | last n =>
    rw [take, bytes, Nat.mul_add, Nat.mul_one]
    omega
  | more n rest ih =>
    rw [take, bytes]
    split
    · omega
    split
    · rw [Nat.mul_add, Nat.mul_one]
      omega
    next h =>
      have hp : cost w n ≤ rows := (cost_iff hw).2 (by omega)
      have spent := (cost_iff hw (n := n) (r := cost w n)).1 (Nat.le_refl _)
      have bound : n + 1 ≤ cost w n * (w + 1) := by
        rw [Nat.mul_add, Nat.mul_one]
        omega
      obtain ⟨x, y⟩ := ih (rows - cost w n)
      have z := Nat.add_le_add bound y
      rw [← Nat.add_mul, Nat.add_sub_of_le hp] at z
      exact ⟨by omega, z⟩

/-- A published interval reaches every byte the visible rows can use.
The extra row also keeps an offscreen point out of the picture. -/
theorem project_covers {w rows head offset seen l r : Nat} {ls : Lines} (hw : 0 < w)
    (h : Fits w (rows + 1) seen ls)
    (projection : project w rows head offset ls = some (l, r)) :
    l ≤ head + offset ∧ head + offset + seen ≤ r := by
  unfold project at projection
  split at projection
  · contradiction
  · dsimp only at projection
    split at projection
    · cases projection
      exact ⟨Nat.add_le_add_left (aligned hw offset).1 _, Nat.add_le_add_left (covers hw h) _⟩
    · contradiction

end RomacsLayout.Grid
