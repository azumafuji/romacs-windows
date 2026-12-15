//! Rebuild store buffers in the image allocator. Cloning a buffer would
//! keep its chunks and property sets shared with the live heap.
use super::{Schema, Settle, Walk};
use crate::copy::{Copier, Partial, broken, next_field, unbox};
use romacs_store::overlays::Overlays;
use romacs_store::props::{Prop, Sticky};
use romacs_store::{Buffer, Op, OverlayEdit, Piece, PropSet, ReadCursor, Runs, Slice, Text, Typed, Value};
use std::any::Any;
use std::sync::Arc;

impl<V: Value + Schema> Schema for Buffer<V> {
    fn walk(&self, w: &mut Walk<'_>) {
        w.own(self.text().len_bytes());
        self.props().walk(w);
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut Settle) {}
    fn copy(&self, c: &mut Copier) -> Self {
        let chunks = copy_chunks(self.text(), 0).collect();
        let props = (!self.props_is_empty()).then(|| self.props().copy(c));
        rebuild(self, chunks, props)
    }
    fn weigh(&self, budget: &mut usize) {
        *budget = budget.saturating_sub(self.text().len_bytes() / 64 + self.props().count());
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        if p.fields.is_empty() {
            let text = self.text();
            let len = text.len_bytes();
            let mut chunks = p.made.take().map_or_else(Vec::new, unbox);
            if p.at < len {
                for bytes in copy_chunks(text, p.at) {
                    p.at += bytes.len();
                    chunks.push(bytes);
                    if p.at < len && c.tick() {
                        p.made = Some(Box::new(chunks));
                        return None;
                    }
                }
            }
            p.field(chunks);
        }
        let props = if self.props_is_empty() {
            None
        } else {
            Some(self.props().copy_step(p.inner(), c)?)
        };
        Some(rebuild(self, next_field(&mut p.take_fields()), props))
    }
}

/// Positions in multibyte buffers count internal bytes. Only raw octets
/// there need expanding, even when resuming in the middle of the text.
fn copy_chunks(text: &Text, start: usize) -> impl Iterator<Item = Vec<u8>> {
    let multibyte = text.is_multibyte();
    text.chunks(start..text.len_bytes())
        .unwrap_or_else(|_| broken("store buffer chunk boundary corrupted"))
        .map(move |(slice, _)| match slice {
            Slice::Raw(bytes) if multibyte => Piece::raw_multibyte(bytes).to_internal().into_owned(),
            Slice::Raw(_) | Slice::Utf8(_) | Slice::Verbatim(_) => slice.as_bytes().to_vec(),
        })
}

fn rebuild<V: Value>(source: &Buffer<V>, chunks: Vec<Vec<u8>>, props: Option<Runs<PropSet<V>>>) -> Buffer<V> {
    let multibyte = source.text().is_multibyte();
    let piece = if chunks.is_empty() {
        Piece::default()
    } else if multibyte {
        Piece::from_internal_chunks(chunks)
            .unwrap_or_else(|_| broken("store buffer held unrepresentable internal bytes"))
    } else {
        Piece::from_raw_chunks(chunks, false)
    };
    let mut buffer = Buffer::new(&piece, multibyte);
    let len = buffer.text().len_bytes();
    if let Some(props) = props {
        buffer.splice_props(0..len, props);
    }
    let markers = source.markers();
    if !markers.is_empty() {
        for id in markers.in_range(0, len) {
            if let (Some(pos), Some(bias)) = (markers.resolve(id), markers.bias(id)) {
                let _ = buffer.set_marker(id, Some((pos, bias)));
            }
        }
    }
    copy_overlays(source.overlays(), &mut buffer);
    buffer
}

fn copy_overlays<V: Value>(overlays: &Overlays, buffer: &mut Buffer<V>) {
    if overlays.is_empty() {
        return;
    }
    let mut place = buffer.whole();
    for (id, range, ov) in overlays.all_entries() {
        let mask = overlays.overlay_prop_mask(id).unwrap_or(u64::MAX);
        let _ = buffer.make_overlay_masked(id, range, ov.front_advance, ov.rear_advance, ov.owner, mask);
        let edits = [
            ov.evaporate.then_some(OverlayEdit::Evaporate(true)),
            ov.invisible.map(|key| OverlayEdit::Invisible(Some(key))),
            ov.face.map(|key| OverlayEdit::Face(Some(key))),
            ov.display.map(|key| OverlayEdit::Display(Some(key))),
        ];
        for edit in edits.into_iter().flatten() {
            let _ = buffer.apply(Op::Overlay { id, edit }, &mut place);
        }
    }
}

/// Runs per batch before joining the prefix and checking the deadline.
const RUN_COPY_BATCH: usize = 64;

impl<V: Value + Schema> Schema for Runs<PropSet<V>> {
    fn walk(&self, w: &mut Walk<'_>) {
        if self.props_is_empty() {
            return;
        }
        for prop in self.runs().flat_map(|(_, set)| set.props()) {
            prop.value.walk(w);
        }
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut Settle) {}
    fn copy(&self, c: &mut Copier) -> Self {
        if self.props_is_empty() {
            return Self::new(self.len(), PropSet::default());
        }
        Self::from_runs(self.runs().map(|(len, set)| (len, copy_prop_set(set, c))))
    }
    fn weigh(&self, budget: &mut usize) {
        *budget = budget.saturating_sub(self.count());
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        if self.props_is_empty() {
            return Some(self.copy(c));
        }
        let mut prefix = p.made.take().map_or_else(Self::default, unbox);
        let len = self.len();
        let mut iter = self.iter(p.at..len);
        while p.at < len {
            let batch = iter.by_ref().take(RUN_COPY_BATCH)
                .map(|(range, set)| (range.len(), copy_prop_set(set, c)));
            prefix.join(Self::from_runs(batch));
            p.at = prefix.len();
            if p.at < len && c.spent() {
                p.made = Some(Box::new(prefix));
                return None;
            }
        }
        Some(prefix)
    }
}

fn copy_prop_set<V: Value + Schema>(set: &PropSet<V>, c: &mut Copier) -> PropSet<V> {
    let mut pair = |p: &Prop<V>| (p.key, p.value.copy(c), copy_typed(&p.typed));
    match set.props() {
        [] => PropSet::default(),
        [p] => PropSet::from_pairs(&[pair(p)]),
        props => PropSet::from_pairs(&props.iter().map(pair).collect::<Vec<_>>()),
    }
}

fn copy_typed(typed: &Typed) -> Typed {
    match typed {
        Typed::FrontSticky(Sticky::Keys(keys)) => Typed::FrontSticky(Sticky::Keys(Arc::from(&**keys))),
        Typed::RearNonsticky(Sticky::Keys(keys)) => Typed::RearNonsticky(Sticky::Keys(Arc::from(&**keys))),
        other => other.clone(),
    }
}

impl Schema for ReadCursor {
    fn walk(&self, _: &mut Walk<'_>) {}
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut Settle) {}
    fn copy(&self, _: &mut Copier) -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use romacs_store::props::{DisplayKey, FaceKey, InvisibleKey};
    use romacs_store::{AnchorId, Bias, Key};

    #[test]
    fn store_buffer_copy_and_copy_step_preserve_both_kinds() {
        let mut raw = vec![0x80u8, b'a', 0xFF];
        raw.extend_from_slice(&romacs_store::internal::encode(0x11_00_00).unwrap());
        let mb = Buffer::<()>::new(&Piece::from_bytes(raw.clone(), true), true);
        let ub = Buffer::new(&Piece::octets(&raw), false);
        let a = AnchorId { origin: 0, serial: 1 };
        let b = AnchorId { origin: 0, serial: 2 };
        let id = AnchorId { origin: 0, serial: 3 };
        let mask = 1u64 << 2;
        let mut copier = Copier::new();
        for mut buf in [mb, ub] {
            let len = buf.text().len_bytes();
            let mut place = buf.whole();
            buf.apply(Op::Marker { id: a, at: Some((0, Bias::Left)) }, &mut place).unwrap();
            buf.apply(Op::Marker { id: b, at: Some((len, Bias::Right)) }, &mut place).unwrap();
            for edit in [
                OverlayEdit::Make { range: 0..len, front_advance: true, rear_advance: false, owner: 7 },
                OverlayEdit::Evaporate(true),
                OverlayEdit::Invisible(Some(InvisibleKey(8))),
                OverlayEdit::Face(Some(FaceKey(9))),
                OverlayEdit::Display(Some(DisplayKey(11))),
            ] {
                buf.apply(Op::Overlay { id, edit }, &mut place).unwrap();
            }
            assert!(buf.set_overlay_prop_mask(id, mask));
            let whole = buf.copy(&mut copier);
            let stepped = buf.copy_step(&mut Partial::default(), &mut copier).unwrap();
            for snapshot in [whole, stepped] {
                assert_eq!(snapshot.text().is_multibyte(), buf.text().is_multibyte());
                assert_eq!(snapshot.text().internal(0..snapshot.text().len_bytes()), buf.text().internal(0..len));
                assert_eq!((snapshot.markers().resolve(a), snapshot.markers().bias(a)), (Some(0), Some(Bias::Left)));
                assert_eq!((snapshot.markers().resolve(b), snapshot.markers().bias(b)), (Some(len), Some(Bias::Right)));
                assert_eq!(snapshot.markers().in_range(0, len), vec![a, b]);
                assert_eq!(snapshot.overlays().range(id), Some(0..len));
                let ov = snapshot.overlays().get(id).unwrap();
                assert_eq!((ov.front_advance, ov.rear_advance, ov.owner), (true, false, 7));
                assert_eq!((ov.evaporate, ov.invisible), (true, Some(InvisibleKey(8))));
                assert_eq!((ov.face, ov.display), (Some(FaceKey(9)), Some(DisplayKey(11))));
                assert_eq!((snapshot.overlays().prop_mask(7), snapshot.overlays().overlay_prop_mask(id)), (mask, Some(mask)));
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct TestVal(u64);
    impl Value for TestVal {
        fn is_nil(&self) -> bool { self.0 == 0 }
        fn key_list(_: &[Key]) -> Self { Self(0) }
        fn fixnum(n: u64) -> Self { Self(n) }
    }
    impl Schema for TestVal {
        fn walk(&self, _: &mut Walk<'_>) {}
        fn any(&self) -> Option<&dyn Any> { Some(self) }
        fn settle(&mut self, _: &mut Settle) {}
        fn copy(&self, _: &mut Copier) -> Self { Self(self.0) }
    }

    #[test]
    fn store_buffer_copy_preserves_properties() {
        let mut buf = Buffer::new(&Piece::plain("abcdef"), true);
        let k1 = Key(2);
        let k2 = Key(40);
        assert!(buf.put_props(0..3, &[(k1, TestVal(11), Typed::None)]));
        assert!(buf.put_props(2..6, &[(k2, TestVal(22), Typed::None)]));
        let mut copier = Copier::new();
        let snapshot = buf.copy(&mut copier);
        assert_eq!(snapshot.props_at(0).get(k1).map(|p| &p.value), Some(&TestVal(11)));
        assert_eq!(snapshot.props_at(2).get(k1).map(|p| &p.value), Some(&TestVal(11)));
        assert_eq!(snapshot.props_at(2).get(k2).map(|p| &p.value), Some(&TestVal(22)));
        assert!(snapshot.props_at(5).get(k1).is_none());
        assert_eq!(snapshot.props_at(5).get(k2).map(|p| &p.value), Some(&TestVal(22)));

        let runs_copy = buf.props().copy(&mut copier);
        assert_eq!(runs_copy.len(), 6);
        assert_eq!(runs_copy.at(2).and_then(|(s, _)| s.get(k1)).map(|p| &p.value), Some(&TestVal(11)));
        assert_eq!(runs_copy.at(2).and_then(|(s, _)| s.get(k2)).map(|p| &p.value), Some(&TestVal(22)));
        let empty_runs: Runs<PropSet<TestVal>> = Runs::default();
        assert!(empty_runs.copy(&mut copier).is_empty());
    }

    #[test]
    fn store_property_runs_resume_after_a_batch() {
        let k_face = Key(3);
        let many = Runs::from_runs((0..500u64).map(|i| {
            (2, PropSet::from_pairs(&[(k_face, TestVal(i % 7 + 1), Typed::None)]))
        }));
        let mut stepped_copier = Copier::new();
        stepped_copier.until(Some(std::time::Instant::now()));
        let mut partial = Partial::default();
        let mut steps = 0usize;
        let stepped = loop {
            steps += 1;
            if let Some(done) = many.copy_step(&mut partial, &mut stepped_copier) {
                break done;
            }
        };
        assert!(steps > 1, "expected multi-step copy for 500 runs, took {steps}");
        assert_eq!((stepped.len(), stepped.count()), (many.len(), many.count()));
        assert_eq!(stepped.runs().collect::<Vec<_>>(), many.runs().collect::<Vec<_>>());
    }

    #[test]
    #[should_panic(expected = "store buffer held unrepresentable internal bytes")]
    fn store_chunks_buffer_rejects_unrepresentable_internal_bytes() {
        let empty: Buffer<()> = Buffer::new(&Piece::default(), true);
        let _ = rebuild(&empty, vec![vec![0xF8, 0x88, 0x80, 0x80, 0x80]], None);
    }
}
