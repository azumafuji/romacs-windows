//! Dead objects whose side effects must run in index order on the VM thread.

/// A sweep can return millions of indices. Keep four bytes per entry up
/// through `u32::MAX`, with a second vector allocated only above that limit.
/// Every index in HIGH follows all of LOW once the chunks are sorted.
#[derive(Default)]
pub(crate) struct Dead {
    low: Vec<u32>,
    high: Vec<usize>,
}

impl Dead {
    #[inline]
    pub(crate) fn push(&mut self, index: usize) {
        match u32::try_from(index) {
            Ok(i) => self.low.push(i),
            Err(_) => self.high.push(index),
        }
    }

    #[inline]
    pub(crate) fn append(&mut self, chunk: &mut Self) {
        self.low.append(&mut chunk.low);
        if !chunk.high.is_empty() { self.high.append(&mut chunk.high); }
    }

    pub(crate) fn sort_unstable(&mut self) {
        self.low.sort_unstable();
        self.high.sort_unstable();
    }

    #[inline]
    pub(crate) fn iter(&self) -> impl Iterator<Item = usize> {
        self.low.iter().map(|&i| i as usize).chain(self.high.iter().copied())
    }
}

impl FromIterator<usize> for Dead {
    fn from_iter<I: IntoIterator<Item = usize>>(indices: I) -> Self {
        let mut dead = Self::default();
        for index in indices { dead.push(index); }
        dead
    }
}

#[cfg(test)]
mod tests {
    use super::Dead;

    #[test]
    fn dead_indices_keep_their_width_and_order_across_chunks() {
        let last = u32::MAX as usize;
        let mut dead: Dead = [last, 1, 0].into_iter().collect();
        let mut chunk: Dead = [last - 1, 2].into_iter().collect();
        dead.append(&mut chunk);
        assert_eq!(chunk.iter().next(), None);
        dead.sort_unstable();
        assert!(dead.iter().eq([0, 1, 2, last - 1, last]));
        assert_eq!(dead.high.capacity(), 0);
        #[cfg(target_pointer_width = "64")]
        {
            let mut chunk: Dead = [usize::MAX, last + 1, 3].into_iter().collect();
            dead.append(&mut chunk);
            assert_eq!(chunk.iter().next(), None);
            dead.sort_unstable();
            assert!(dead.iter().eq([0, 1, 2, 3, last - 1, last, last + 1, usize::MAX]));
        }
    }
}
