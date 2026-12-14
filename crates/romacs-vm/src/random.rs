//! GNU's pseudo-random integers (fns.c `random`, sysdep.c, bignum.c) over
//! glibc's `srandom`/`random` `TYPE_3` generator, reproduced exactly so a
//! seeded sequence equals GNU's on glibc hosts.

use crate::repr::low_word;

/// glibc `random_r.c` `TYPE_3`: degree 31, separation 3.
const DEGREE: usize = 31;
const SEPARATION: usize = 3;
/// random () yields 31 bits (sysdep.c `RAND_BITS`).
const RAND_BITS: u32 = 31;
/// lisp.h on a 64-bit build: 62 fixnum bits, INTMASK = 2^62 - 1.
const FIXNUM_BITS: u32 = 62;
const INTMASK: u64 = (1 << FIXNUM_BITS) - 1;

#[derive(romacs_snapshot::Snapshot)]
pub(crate) struct Random {
    state: [i32; DEGREE],
    front: usize,
    rear: usize,
}

impl Random {
    /// srandom (SEED).
    pub(crate) fn seeded(seed: u32) -> Self {
        let seed = if seed == 0 { 1 } else { seed };
        let mut state = [0i32; DEGREE];
        let mut word = seed.cast_signed();
        state[0] = word;
        for slot in state.iter_mut().skip(1) {
            // Schrage's split keeps both products within i32. They have
            // the same sign, so their difference also fits for signed seeds.
            let (hi, lo) = (word / 127_773, word % 127_773);
            word = 16_807 * lo - 2_836 * hi;
            if word < 0 { word += i32::MAX; }
            *slot = word;
        }
        let mut random = Random { state, front: SEPARATION, rear: 0 };
        for _ in 0..DEGREE * 10 { random.next(); }
        random
    }
    /// `init_random`: a seed from the system's entropy, else the time and pid.
    pub(crate) fn from_entropy() -> Self {
        let seed = if let Ok(bytes) = crate::host::random_seed() {
            u32::from_ne_bytes(bytes)
        } else {
            let now = crate::host::clock().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            low_word(now.as_secs()) ^ now.subsec_nanos() ^ crate::host::pid()
        };
        Random::seeded(seed)
    }
    /// `seed_random`: SEED's bytes folded into an `unsigned int` by xor.
    pub(crate) fn seed_bytes(&mut self, seed: &[u8]) {
        let mut arg = [0u8; 4];
        for (i, &byte) in seed.iter().enumerate() { arg[i % 4] ^= byte; }
        *self = Random::seeded(u32::from_ne_bytes(arg));
    }
    /// random (): 31 bits.
    fn next(&mut self) -> u64 {
        let value = self.state[self.front].cast_unsigned().wrapping_add(self.state[self.rear].cast_unsigned());
        self.state[self.front] = value.cast_signed();
        self.front += 1;
        if self.front == DEGREE { self.front = 0; }
        self.rear += 1;
        if self.rear == DEGREE { self.rear = 0; }
        u64::from(value >> 1)
    }
    /// Accumulate whole 31-bit draws, wrapping excess bits back into the low end.
    fn draw(&mut self, bits: u32) -> u64 {
        let mut value = 0_u64;
        for _ in 0..bits.div_ceil(RAND_BITS) {
            value = self.next() ^ value.rotate_left(RAND_BITS);
        }
        value
    }
    /// `get_random`: `FIXNUM_BITS` random bits.
    pub(crate) fn bits(&mut self) -> u64 {
        let value = self.draw(FIXNUM_BITS);
        (value ^ (value >> (u64::BITS - FIXNUM_BITS))) & INTMASK
    }
    /// (random): every fixnum equally likely (`make_ufixnum` wraps the bits).
    pub(crate) fn fixnum(&mut self) -> i64 {
        let bits = self.bits();
        if bits >> (FIXNUM_BITS - 1) == 1 { bits.cast_signed() - (1 << FIXNUM_BITS) } else { bits.cast_signed() }
    }
    /// `get_random_fixnum`: [0, LIMIT) for a positive fixnum LIMIT.
    pub(crate) fn below(&mut self, limit: i64) -> i64 {
        let difflim = INTMASK.cast_signed() - limit + 1;
        loop {
            let r = self.bits().cast_signed();
            let remainder = r % limit;
            if r - remainder <= difflim { return remainder; }
        }
    }
    /// `get_random_limb_lim`: [0, LIMIT), or any limb when LIMIT is 0.
    fn limb_below(&mut self, limit: u64) -> u64 {
        let difflim = limit.wrapping_neg();
        loop {
            let r = self.draw(u64::BITS);
            if limit == 0 { return r; }
            let remainder = r % limit;
            if r - remainder <= difflim { return remainder; }
        }
    }
    /// `get_random_bignum`: [0, LIMIT) for a positive bignum LIMIT, chosen one
    /// 64-bit limb at a time from the most significant.
    pub(crate) fn below_bignum(&mut self, limit: &num_bigint::BigUint) -> num_bigint::BigUint {
        let limbs = limit.to_u64_digits();
        let n = limbs.len();
        let high = limbs[n - 1];
        // BigUint takes low 32-bit digits first, even on big-endian hosts.
        let digits = |limb| [low_word(limb), low_word(limb >> 32)];
        let mut result = vec![[0; 2]; n];
        loop {
            let top = self.limb_below(high.wrapping_add(u64::from(n > 1)));
            let mut edgy = top == high;
            result[n - 1] = digits(top);
            for i in (0..n - 1).rev() {
                let limb = self.draw(u64::BITS);
                if edgy {
                    if limbs[i] < limb { break; }
                    edgy = limbs[i] == limb;
                }
                result[i] = digits(limb);
            }
            if !edgy { break; }
        }
        num_bigint::BigUint::new(result.into_flattened())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pinned GNU sequence with a seed that folds to zero on either byte order.
    #[test]
    fn seeded_draws_across_fixnums_and_bignum_limbs() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let reply = vm.eval_source_raw(r#"(list (random "abcdabcd") (random) (random 137)
            (random #x18abcdef0423456789fedcba0123456789)
            (random #x10000000000000000) (random #x4000000000000000) (random))"#)?;
        assert_eq!(vm.display(reply)?, concat!(
            "(-525573020410582217 -100804076979119505 30 ",
            "3188224343712307038220673031416809716127 ",
            "18213056454714769319 886429907153086085 -664291250148300907)"
        ));
        Ok(())
    }

    /// glibc 2.44's srandom then random, recorded through ctypes.
    #[test]
    fn matches_glibc_random() {
        let mut random = Random::seeded(1);
        let got: Vec<u64> = (0..5).map(|_| random.next()).collect();
        assert_eq!(got, [1_804_289_383, 846_930_886, 1_681_692_777, 1_714_636_915, 1_957_747_793]);
        let mut random = Random::seeded(0xdead_beef);
        let got: Vec<u64> = (0..3).map(|_| random.next()).collect();
        assert_eq!(got, [352_217_057, 918_588_210, 499_345_174]);
    }
}
