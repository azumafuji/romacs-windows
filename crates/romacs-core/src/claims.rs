//! Buffer, feature and file claims: one holder per key, the others queued in
//! the order they asked (`CORE-SEAM.md` §3, step 4).

use std::collections::btree_map::{Entry, OccupiedEntry};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::turn::{BufferId, Busy, ClaimKey, TurnId};

const MIN_KEY: ClaimKey = ClaimKey::Buffer(BufferId(0));

fn next_for_turn(index: &BTreeSet<(TurnId, ClaimKey)>, turn: TurnId) -> Option<(TurnId, ClaimKey)> {
    // MIN_KEY must sort first in `ClaimKey`'s derived `Ord`.
    const _: fn(ClaimKey) = |key| match key {
        ClaimKey::Buffer(_)
        | ClaimKey::Feature(_)
        | ClaimKey::File(_)
        | ClaimKey::Output { .. } => {}
    };
    if index.is_empty() {
        return None;
    }
    index
        .range((turn, MIN_KEY)..)
        .next()
        .copied()
        .filter(|&(t, _)| t == turn)
}

/// The holder of each claim and the turns queued behind it.
#[derive(Debug, Default)]
pub struct Claims {
    held: BTreeMap<ClaimKey, Claim>,
    held_by: BTreeSet<(TurnId, ClaimKey)>,
    waiting_on: BTreeSet<(TurnId, ClaimKey)>,
}

#[derive(Debug)]
struct Claim {
    holder: TurnId,
    queued: VecDeque<TurnId>,
}

fn hand_on_entry(
    waiting_on: &mut BTreeSet<(TurnId, ClaimKey)>,
    held_by: &mut BTreeSet<(TurnId, ClaimKey)>,
    mut slot: OccupiedEntry<'_, ClaimKey, Claim>,
) -> Option<TurnId> {
    let key = *slot.key();
    let Some(next) = slot.get_mut().hand_on() else {
        slot.remove();
        return None;
    };
    waiting_on.remove(&(next, key));
    held_by.insert((next, key));
    Some(next)
}

impl Claims {
    /// Claim KEY for TURN: granted when free or already TURN's.
    ///
    /// # Errors
    /// [`Busy`] with the holder, TURN queued once behind it.
    pub fn claim(&mut self, key: ClaimKey, turn: TurnId) -> Result<(), Busy> {
        match self.held.entry(key) {
            Entry::Vacant(slot) => {
                slot.insert(Claim {
                    holder: turn,
                    queued: VecDeque::new(),
                });
                self.held_by.insert((turn, key));
                Ok(())
            }
            Entry::Occupied(mut slot) => {
                let claim = slot.get_mut();
                if claim.holder == turn {
                    return Ok(());
                }
                if self.waiting_on.insert((turn, key)) {
                    claim.queued.push_back(turn);
                }
                Err(Busy {
                    holder: claim.holder,
                })
            }
        }
    }

    /// Claim KEY for TURN only when it is free or already TURN's: a
    /// refusal queues nothing, for a write that goes on regardless or a
    /// claim a turn need not wait for.
    pub fn grant(&mut self, key: ClaimKey, turn: TurnId) -> bool {
        match self.held.entry(key) {
            Entry::Vacant(slot) => {
                slot.insert(Claim {
                    holder: turn,
                    queued: VecDeque::new(),
                });
                self.held_by.insert((turn, key));
                true
            }
            Entry::Occupied(slot) => slot.get().holder == turn,
        }
    }

    /// Only files being loaded, independent of the number of buffers
    /// claimed or libraries loaded previously.
    pub fn loading_files(&self) -> impl Iterator<Item = (usize, TurnId)> + '_ {
        self.held.range(ClaimKey::File(0)..=ClaimKey::File(usize::MAX)).filter_map(|(key, claim)| {
            if let ClaimKey::File(id) = key { Some((*id, claim.holder)) } else { None }
        })
    }

    /// Output keys sort last. No path lookup is needed on ordinary saves
    /// until a writer actually parks on a pipe.
    #[must_use]
    pub fn has_outputs(&self) -> bool {
        matches!(self.held.last_key_value(), Some((ClaimKey::Output { .. }, _)))
    }

    /// Whether no key is claimed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// The turn writing KEY, if any.
    #[must_use]
    pub fn holder(&self, key: ClaimKey) -> Option<TurnId> {
        self.held.get(&key).map(|claim| claim.holder)
    }

    /// Release what TURN holds, each key handed to its first queued turn.
    /// Gives the (key, turn) pairs handed on, to resume in that order.
    pub fn release(&mut self, turn: TurnId) -> Vec<(ClaimKey, TurnId)> {
        self.withdraw(turn);
        let mut handed = Vec::new();
        while let Some(entry @ (_, key)) = next_for_turn(&self.held_by, turn) {
            self.held_by.remove(&entry);
            if let Entry::Occupied(slot) = self.held.entry(key)
                && let Some(next) = hand_on_entry(&mut self.waiting_on, &mut self.held_by, slot)
            {
                handed.push((key, next));
            }
        }
        handed
    }

    /// The smallest key TURN is queued for and the turn holding it, if TURN waits.
    fn waits_for(&self, turn: TurnId) -> Option<(ClaimKey, TurnId)> {
        let (_, key) = next_for_turn(&self.waiting_on, turn)?;
        self.held.get(&key).map(|claim| (key, claim.holder))
    }

    /// The turns that wait on each other through TURN's wait, if it closes
    /// a cycle: TURN first, then each holder it waits for in turn, each
    /// with the key it is queued for.
    #[must_use]
    pub fn cycle(&self, turn: TurnId) -> Option<Vec<(TurnId, ClaimKey)>> {
        let (first_key, first_holder) = self.waits_for(turn)?;
        if first_holder == turn {
            return Some(vec![(turn, first_key)]);
        }
        let mut at = first_holder;
        let mut chain = Vec::new();
        let mut seen = BTreeSet::new();
        while let Some((key, holder)) = self.waits_for(at) {
            if !seen.insert(at) {
                return None;
            }
            if chain.is_empty() {
                chain.push((turn, first_key));
            }
            chain.push((at, key));
            if holder == turn {
                return Some(chain);
            }
            at = holder;
        }
        None
    }

    /// Take TURN out of the queues it waits in.
    pub fn withdraw(&mut self, turn: TurnId) {
        while let Some(entry @ (_, key)) = next_for_turn(&self.waiting_on, turn) {
            self.waiting_on.remove(&entry);
            if let Some(claim) = self.held.get_mut(&key) {
                claim.queued.retain(|&queued| queued != turn);
            }
        }
    }

    /// Release KEY alone when TURN holds it, before the turn ends: the
    /// turn it is handed to, if one was queued.
    pub fn release_key(&mut self, key: ClaimKey, turn: TurnId) -> Option<TurnId> {
        let Entry::Occupied(slot) = self.held.entry(key) else {
            return None;
        };
        if slot.get().holder != turn {
            return None;
        }
        self.held_by.remove(&(turn, key));
        hand_on_entry(&mut self.waiting_on, &mut self.held_by, slot)
    }
}

impl Claim {
    /// The first queued turn made the holder, if any.
    fn hand_on(&mut self) -> Option<TurnId> {
        let next = self.queued.pop_front()?;
        self.holder = next;
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_closing_a_cycle_names_its_turns_and_one_that_does_not_none() {
        const C: ClaimKey = ClaimKey::Buffer(crate::BufferId(3));
        let mut claims = Claims::default();
        for (buffer, turn) in [(A, 1), (B, 2), (C, 3)] {
            assert_eq!(claims.claim(buffer, TurnId(turn)), Ok(()));
        }
        assert!(claims.claim(B, TurnId(1)).is_err());
        assert_eq!(claims.cycle(TurnId(1)), None, "1 waits for 2, which waits for nothing");
        assert!(claims.claim(C, TurnId(2)).is_err());
        assert_eq!(claims.cycle(TurnId(2)), None);
        assert!(claims.claim(A, TurnId(3)).is_err());
        assert_eq!(claims.cycle(TurnId(3)), Some(vec![(TurnId(3), A), (TurnId(1), B), (TurnId(2), C)]));
        claims.withdraw(TurnId(3));
        assert_eq!(claims.cycle(TurnId(1)), None, "withdrawn: the chain ends at 3");
        assert_eq!(claims.release(TurnId(3)), [(C, TurnId(2))]);
    }

    const A: ClaimKey = ClaimKey::Buffer(crate::BufferId(1));
    const B: ClaimKey = ClaimKey::Buffer(crate::BufferId(2));

    #[test]
    fn a_buffer_goes_to_its_queued_turns_in_order() {
        let mut claims = Claims::default();
        assert_eq!(claims.claim(A, TurnId(1)), Ok(()));
        assert_eq!(claims.claim(A, TurnId(1)), Ok(()));
        let busy = Busy { holder: TurnId(1) };
        assert_eq!(claims.claim(A, TurnId(3)), Err(busy));
        assert_eq!(claims.claim(A, TurnId(2)), Err(busy));
        assert_eq!(claims.claim(A, TurnId(3)), Err(busy));
        assert_eq!(claims.claim(B, TurnId(2)), Ok(()));
        assert_eq!(claims.release(TurnId(1)), [(A, TurnId(3))]);
        assert_eq!(claims.release(TurnId(3)), [(A, TurnId(2))]);
        assert_eq!(claims.release(TurnId(2)), []);
        assert_eq!((claims.holder(A), claims.holder(B)), (None, None));
    }

    #[test]
    fn one_buffer_released_early_goes_on_and_the_rest_stay() {
        let mut claims = Claims::default();
        assert_eq!(claims.claim(A, TurnId(1)), Ok(()));
        assert_eq!(claims.claim(B, TurnId(1)), Ok(()));
        assert!(claims.claim(A, TurnId(2)).is_err());
        assert_eq!(claims.release_key(A, TurnId(2)), None, "only the holder releases");
        assert_eq!(claims.release_key(A, TurnId(1)), Some(TurnId(2)));
        assert_eq!(claims.release_key(B, TurnId(1)), None);
        assert_eq!((claims.holder(A), claims.holder(B)), (Some(TurnId(2)), None));
    }

    #[test]
    fn a_grant_takes_a_free_buffer_and_queues_nothing() {
        let mut claims = Claims::default();
        assert!(claims.is_empty());
        assert!(claims.grant(A, TurnId(1)));
        assert!(claims.grant(A, TurnId(1)));
        assert!(!claims.grant(A, TurnId(2)));
        assert_eq!(claims.release(TurnId(1)), [], "the refused grant queued no turn");
        assert!(claims.is_empty());
    }

    #[test]
    fn a_released_turn_leaves_the_queues_it_was_in() {
        let mut claims = Claims::default();
        assert_eq!(claims.claim(A, TurnId(1)), Ok(()));
        assert!(claims.claim(A, TurnId(2)).is_err());
        assert_eq!(claims.release(TurnId(2)), []);
        assert_eq!(claims.release(TurnId(1)), []);
        assert_eq!(claims.holder(A), None);
    }

    fn assert_invariants(claims: &Claims) {
        let mut expected_held = BTreeSet::new();
        let mut expected_wait = BTreeSet::new();
        for (&key, claim) in &claims.held {
            expected_held.insert((claim.holder, key));
            let mut seen = BTreeSet::new();
            for &queued in &claim.queued {
                assert_ne!(queued, claim.holder);
                assert!(seen.insert(queued));
                expected_wait.insert((queued, key));
            }
        }
        assert_eq!(claims.held_by, expected_held);
        assert_eq!(claims.waiting_on, expected_wait);
    }

    #[test]
    fn release_hands_off_multiple_keys_in_sorted_order() {
        let min_buf = ClaimKey::Buffer(BufferId(0));
        let max_out = ClaimKey::Output {
            device: u64::MAX,
            inode: u64::MAX,
        };
        let keys = [max_out, ClaimKey::File(7), ClaimKey::Feature(3), min_buf];
        let max_turn = TurnId(u64::MAX);
        let mut claims = Claims::default();
        for key in keys {
            assert_eq!(claims.claim(key, max_turn), Ok(()));
        }
        assert!(claims.claim(keys[0], TurnId(2)).is_err());
        assert!(claims.claim(keys[1], TurnId(3)).is_err());
        assert!(claims.claim(keys[2], TurnId(2)).is_err());
        assert!(claims.claim(keys[3], TurnId(4)).is_err());
        assert_invariants(&claims);

        assert_eq!(
            claims.release(max_turn),
            vec![
                (min_buf, TurnId(4)),
                (ClaimKey::Feature(3), TurnId(2)),
                (ClaimKey::File(7), TurnId(3)),
                (max_out, TurnId(2)),
            ]
        );
        for turn in [2, 3, 4] {
            assert_eq!(claims.release(TurnId(turn)), []);
        }
        assert_invariants(&claims);
        assert!(claims.is_empty());
    }

    #[test]
    fn duplicate_claims_and_withdraw_preserve_fifo_and_holds() {
        let mut claims = Claims::default();
        assert_eq!(claims.claim(A, TurnId(1)), Ok(()));
        assert_eq!(claims.claim(B, TurnId(2)), Ok(()));
        assert!(claims.claim(A, TurnId(2)).is_err());
        assert!(claims.claim(A, TurnId(3)).is_err());
        assert!(claims.claim(A, TurnId(2)).is_err());
        assert!(!claims.grant(A, TurnId(4)));
        claims.withdraw(TurnId(2));
        assert_eq!(claims.holder(B), Some(TurnId(2)));
        assert!(claims.claim(A, TurnId(2)).is_err());
        assert_invariants(&claims);

        assert_eq!(claims.release(TurnId(1)), [(A, TurnId(3))]);
        assert_eq!(claims.release(TurnId(3)), [(A, TurnId(2))]);
        assert_eq!(claims.release(TurnId(2)), []);
        assert_invariants(&claims);
        assert!(claims.is_empty());
    }

    #[test]
    fn multikey_wait_preserves_smallest_key_cycle_rho_and_withdraw() {
        const C: ClaimKey = ClaimKey::Buffer(crate::BufferId(3));
        const D: ClaimKey = ClaimKey::Buffer(crate::BufferId(4));
        let mut claims = Claims::default();
        for (key, turn) in [(A, 1), (B, 2), (C, 3), (D, 4)] {
            assert_eq!(claims.claim(key, TurnId(turn)), Ok(()));
        }
        assert!(claims.claim(C, TurnId(1)).is_err());
        assert!(claims.claim(B, TurnId(1)).is_err());
        assert!(claims.claim(A, TurnId(3)).is_err());
        assert_eq!(claims.cycle(TurnId(1)), None);
        assert_eq!(claims.release_key(B, TurnId(2)), Some(TurnId(1)));
        assert_eq!(claims.cycle(TurnId(1)), Some(vec![(TurnId(1), C), (TurnId(3), A)]));
        assert!(claims.claim(A, TurnId(4)).is_err());
        assert_eq!(claims.cycle(TurnId(4)), None);
        assert!(claims.claim(D, TurnId(3)).is_err());
        claims.withdraw(TurnId(3));
        assert_eq!(claims.cycle(TurnId(1)), None);
        for turn in [4, 1, 3] {
            assert_eq!(claims.release(TurnId(turn)), []);
        }
        assert_invariants(&claims);
        assert!(claims.is_empty());
    }

    #[test]
    fn large_unrelated_keys_stay_indexed_for_release_withdraw_and_cycle() {
        const K: u64 = 4_096;
        let mut claims = Claims::default();
        for i in 0..K {
            assert!(claims.grant(ClaimKey::Buffer(BufferId(i)), TurnId(i + 1)));
        }
        let (ka, kb) = (ClaimKey::Buffer(BufferId(K)), ClaimKey::Buffer(BufferId(K + 1)));
        let (ta, tb, tail) = (TurnId(K + 1), TurnId(K + 2), TurnId(K + 3));
        assert!(claims.grant(ka, ta) && claims.grant(kb, tb));
        assert!(claims.claim(kb, ta).is_err() && claims.claim(ka, tb).is_err());
        assert!(claims.claim(ka, tail).is_err());
        for _ in 0..200 {
            assert_eq!(claims.cycle(tail), None);
            assert_eq!(claims.cycle(ta), Some(vec![(ta, kb), (tb, ka)]));
            let peer = TurnId(K + 10);
            assert!(claims.claim(ClaimKey::Buffer(BufferId(0)), peer).is_err());
            assert!(claims.claim(ClaimKey::Buffer(BufferId(0)), peer).is_err());
            claims.withdraw(peer);
            assert!(claims.grant(ClaimKey::Buffer(BufferId(K + 2)), peer));
            assert_eq!(claims.release(peer), []);
        }
        for i in 0..K {
            assert_eq!(claims.release(TurnId(i + 1)), []);
        }
        for turn in [tail, ta, tb] {
            let _ = claims.release(turn);
        }
        assert_invariants(&claims);
        assert!(claims.is_empty());
    }
}
