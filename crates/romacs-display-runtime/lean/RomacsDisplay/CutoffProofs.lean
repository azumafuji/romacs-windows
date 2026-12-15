import RomacsDisplay.Cutoff

/-!
The reader table and one counter implement a history predicate.
A tracked key survives exactly when every discard since it was stamped
reserved its frame. We reason about completed discards, not the mutex,
transport, choice of reserved roots or scheduling of readers.
-/

namespace RomacsDisplay

private def Unique (rs : Readers) : Prop := rs.Pairwise (fun a b => a.1 ≠ b.1)

private theorem unique_add {rs : Readers} (h : Unique rs) (before : Nat) (ks : List Root) :
    Unique (ks.foldl (reserve before) rs) := by
  induction ks generalizing rs with
  | nil => exact h
  | cons k ks ih =>
    apply ih
    unfold reserve
    cases e : rs.lookup k with
    | some => exact h
    | none =>
      have free := List.lookup_eq_none_iff.mp e
      simp only [Unique, Option.isSome_none, Bool.false_eq_true, ite_false, List.pairwise_append]
      exact ⟨h, by simp, fun a ha b hb => by
        obtain rfl := List.mem_singleton.mp hb
        exact Ne.symm (by simpa using free a ha)⟩

private theorem unique_run (history : List (List Root)) {s : Cutoff} (h : Unique s.readers) :
    Unique (history.foldl discard s).readers := by
  induction history generalizing s with
  | nil => exact h
  | cons roots rest ih => exact ih (unique_add (List.Pairwise.filter _ h) _ roots)

-- A first lookup and Rust's scan agree because a root has at most one start.
private theorem protected_lookup {rs : Readers} (h : Unique rs) (r : Root) (g : Nat) :
    protectedBy rs r g =
      (rs.lookup r).any (fun start => g == 0 || decide (start ≤ g)) := by
  induction rs with
  | nil => simp [protectedBy, List.lookup]
  | cons first tail ih =>
    obtain ⟨k, start⟩ := first
    obtain ⟨free, rest⟩ := List.pairwise_cons.mp h
    by_cases hr : r = k
    · subst k
      have empty : tail.lookup r = none :=
        List.lookup_eq_none_iff.mpr (fun x hx => by simpa using free x hx)
      rw [show protectedBy ((r, start) :: tail) r g =
        ((r == r) && (g == 0 || decide (start ≤ g)) || protectedBy tail r g) from rfl, ih rest, empty]
      simp [List.lookup]
    · have h' : (r == k) = false := by simp [hr]
      rw [show protectedBy ((k, start) :: tail) r g =
        ((r == k) && (g == 0 || decide (start ≤ g)) || protectedBy tail r g) from rfl, ih rest]
      simp [List.lookup, h']

private theorem retain_lookup (rs : Readers) (roots : List Root) (r : Root) :
    (rs.filter fun p => decide (p.1 ∈ roots)).lookup r =
      if r ∈ roots then rs.lookup r else none := by
  induction rs with
  | nil => simp
  | cons p tail ih =>
    obtain ⟨k, start⟩ := p
    by_cases h : k = r
    · subst k
      by_cases hr : r ∈ roots <;> simp [hr, ih, List.filter, List.lookup]
    · have h' : (r == k) = false := by simp [Ne.symm h]
      by_cases hk : k ∈ roots <;> simp [hk, h', ih, List.filter, List.lookup]

private theorem reserve_lookup (rs : Readers) (before r k : Nat) :
    (reserve before rs k).lookup r =
      if r = k then some ((rs.lookup r).getD before) else rs.lookup r := by
  by_cases h : r = k
  · subst k
    cases hx : rs.lookup r <;> simp [reserve, hx, List.lookup_append, List.lookup]
  · have h' : (r == k) = false := by simp [h]
    unfold reserve
    split <;> simp [h', List.lookup_append, List.lookup]

private theorem add_all (roots : List Root) (rs : Readers) (before r : Nat) :
    (roots.foldl (reserve before) rs).lookup r =
      if r ∈ roots then some ((rs.lookup r).getD before) else rs.lookup r := by
  induction roots generalizing rs with
  | nil => simp
  | cons k ks ih =>
    rw [List.foldl_cons, ih, reserve_lookup]
    by_cases h : r = k <;> simp [h]

/-- Without an exception, a key must be at least as new as the last discard. -/
def oldest (s : Cutoff) (r : Root) : Nat :=
  (s.readers.lookup r).getD s.generation

theorem oldest_discard (s : Cutoff) (roots : List Root) (r : Root) :
    oldest (discard s roots) r = if r ∈ roots then oldest s r else s.generation + 1 := by
  simp only [oldest, discard, add_all, retain_lookup]
  by_cases h : r ∈ roots <;> simp [h]

private def Valid (s : Cutoff) : Prop := ∀ r, oldest s r ≤ s.generation

private theorem valid_discard {s : Cutoff} (h : Valid s) (roots : List Root) :
    Valid (discard s roots) := by
  intro r
  rw [oldest_discard]
  change _ ≤ s.generation + 1
  specialize h r
  split <;> omega

private theorem valid_run {s : Cutoff} (h : Valid s) (history : List (List Root)) :
    Valid (history.foldl discard s) := by
  induction history generalizing s with
  | nil => exact h
  | cons roots rest ih => exact ih (valid_discard h roots)

private theorem threshold {s : Cutoff} (h : Valid s)
    (history : List (List Root)) (r : Root) (stamp : Nat) :
    oldest (history.foldl discard s) r ≤ stamp ↔
      oldest s r ≤ stamp ∧ ∀ roots ∈ history.drop (stamp - s.generation), r ∈ roots := by
  induction history generalizing s with
  | nil => simp
  | cons roots rest ih =>
    rw [List.foldl_cons, ih (valid_discard h roots), oldest_discard]
    have bound := h r
    change (if _ then _ else _) ≤ _ ∧ (∀ x ∈ rest.drop (stamp - (s.generation + 1)), _) ↔ _
    by_cases current : stamp ≤ s.generation
    · have h₀ : stamp - s.generation = 0 := by omega
      have h₁ : stamp - (s.generation + 1) = 0 := by omega
      by_cases hr : r ∈ roots <;> simp [h₀, h₁, hr] <;> omega
    · have later : stamp - s.generation = (stamp - (s.generation + 1)) + 1 := by omega
      have hs : oldest s r ≤ stamp := by omega
      have hc : s.generation + 1 ≤ stamp := by omega
      by_cases hr : r ∈ roots <;> simp [later, hr, hs, hc]

theorem tracked_survives (history : List (List Root)) (r : Root)
    (stamp : Nat) (positive : 0 < stamp) (queued : Bool) :
    keep (history.foldl discard {}) queued (some r) stamp = true ↔
      ∀ roots ∈ history.drop (stamp - 1), r ∈ roots := by
  have init : Valid {} := by intro k; simp [oldest]
  have ok := valid_run init history r
  have unique := unique_run history (s := {}) (by simp [Unique])
  have same : ∀ s : Cutoff, Unique s.readers → (keep s queued (some r) stamp = true ↔
      s.generation ≤ stamp ∨ oldest s r ≤ stamp) := by
    intro s u
    simp only [keep, protected_lookup u]
    cases e : s.readers.lookup r <;> simp [e, oldest, Nat.ne_of_gt positive]
  rw [same _ unique]
  rw [or_iff_right_of_imp (Nat.le_trans ok), threshold init]
  have first : oldest {} r ≤ stamp := positive
  exact and_iff_right first

/-- Filtering any queue of stamped keys keeps exactly the entries allowed by
the history in their original order, including equal keys. The payload is
opaque. A queued synthetic event (stamp zero) has its own policy below. -/
theorem queue_survives {α : Type} (history : List (List Root))
    (events : List α) (frame stamp : α → Nat) (positive : ∀ e ∈ events, 0 < stamp e) :
    events.filter (fun e => keep (history.foldl discard {}) true (some (frame e)) (stamp e)) =
      events.filter (fun e => (history.drop (stamp e - 1)).all (·.contains (frame e))) := by
  apply List.filter_congr
  intro e he
  rw [Bool.eq_iff_iff, tracked_survives history _ _ (positive e he)]
  simp

/-- A synthetic quit already in the queue follows this discard's reservation,
with no requirement on earlier discards. -/
theorem synthetic_queued (history : List (List Root)) (roots : List Root) (r : Root) :
    keep (discard (history.foldl discard {}) roots) true (some r) 0 = true ↔ r ∈ roots := by
  let s : Cutoff := history.foldl discard {}
  have h : Unique s.readers := unique_run history (s := {}) (by simp [Unique])
  have unique : Unique (discard s roots).readers := unique_add (List.Pairwise.filter _ h) _ roots
  change keep (discard s roots) true (some r) 0 = true ↔ r ∈ roots
  simp only [keep, protected_lookup unique]
  simp only [discard, add_all, retain_lookup]
  by_cases h : r ∈ roots <;> simp [h]

theorem synthetic_in_transit (s : Cutoff) (r : Root) :
    keep s false (some r) 0 = true := by simp [keep]

theorem system_event (s : Cutoff) (queued : Bool) (stamp : Nat) :
    keep s queued none stamp = true := rfl

end RomacsDisplay
