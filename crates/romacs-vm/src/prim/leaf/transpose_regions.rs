//! editfns.c `Ftranspose_regions`: the two regions' text swapped in place.
//! The span from the first region's start to the second's end keeps its
//! length, so the swap is one overwrite of it (`prims/transpose_regions.rs`
//! runs `modify_text`'s bracket around it).  Text properties travel with
//! their text, point and markers follow `transpose_markers` (or keep their
//! characters with LEAVE-MARKERS), and overlays keep their characters, as
//! GNU's overlay tree is not in the marker chain.
use super::casing::char_offset;
use super::{Fault, Leaf, Value, data};
use romacs_store::AnchorId;
use crate::coordinates::ByteOffset;
use crate::text_access::TextRef;

fn byte_at(text: TextRef<'_>, position: i64) -> Result<ByteOffset, Fault> {
    text.byte_of_char(char_offset(position)?).map_err(Fault::Error)
}

/// A text's property runs: character START and END, and the properties.
type PropRuns = Vec<(i64, i64, Vec<(crate::properties::Key, Value)>)>;
/// Two regions as given (each ordered) and in buffer order.
type Spans = ([i64; 4], [i64; 4]);

/// `transpose_markers`' move of the character position AT for regions
/// S1..E1 and S2..E2 (S1 <= E1 <= S2 <= E2).
fn transposed(at: i64, [s1, e1, s2, e2]: [i64; 4]) -> i64 {
    if at < s1 || at >= e2 { at }
    else if at < e1 { at + (e2 - s2) + (s2 - e1) }
    else if at < s2 { at + (e2 - s2) - (e1 - s1) }
    else { at - (e1 - s1) - (s2 - e1) }
}

/// A position inside the span to place again once the text is swapped:
/// a marker's anchor, an overlay's (its buffer, value and both ends), or
/// a sharing buffer's narrowing and point.
enum Place {
    Marker(AnchorId, romacs_store::Bias, i64),
    Overlay(Value, Value, i64, i64),
    /// A sharing buffer's narrowing and point, which GNU keeps in markers
    /// of the shared text (`begv_marker`, `pt_marker`, `zv_marker`): all three
    /// move as markers do.
    View(usize, [i64; 3]),
}

impl Leaf<'_> {
    /// `validate_region` on both regions, then their order, the overlap
    /// error and the no-op: the regions as given, each ordered, and in
    /// buffer order [S1, E1, S2, E2]; None when nothing changes.
    pub fn transpose_regions_span(&mut self, startr1: Value, endr1: Value, startr2: Value, endr2: Value) -> std::result::Result<Option<Spans>, Fault> {
        let (a1, b1) = self.validate_region(startr1, endr1)?;
        let (a2, b2) = self.validate_region(startr2, endr2)?;
        let [s1, e1, s2, e2] = if a2 < b1 { [a2, b2, a1, b1] } else { [a1, b1, a2, b2] };
        if s2 < e1 { return Err(Fault::Error("Transposed regions overlap".into())); }
        if (s1 == e1 || s2 == e2) && e1 == s2 { return Ok(None); }
        Ok(Some(([a1, b1, a2, b2], [s1, e1, s2, e2])))
    }

    /// The swap of S1..E1 with S2..E2, after `modify_text`'s hooks: undo
    /// recorded as `record_change` does (one change of the span when the
    /// regions' lengths differ, else one per region), the text and its
    /// properties moved, then point, markers and overlays placed.
    /// ARGS are the regions as given: GNU clears their properties in that
    /// order, and over STARTR1..ENDR2 when the lengths differ.
    pub fn transpose_regions_swap(&mut self, args: [i64; 4], span: [i64; 4], leave_markers: bool) -> std::result::Result<(), Fault> {
        let [s1, e1, s2, e2] = span;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        if e1 - s1 == e2 - s2 && e1 != s2 {
            self.vm.record_change_span(index, s1, e1 - s1).map_err(Fault::Error)?;
            self.vm.record_change_span(index, s2, e2 - s2).map_err(Fault::Error)?;
        } else {
            self.vm.record_change_span(index, s1, e2 - s1).map_err(Fault::Error)?;
        }
        self.record_regions_cleared(index, args, span)?;
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let [b1, f1, b2, f2] = span.map(|position| byte_at(text, position));
        let [b1, f1, b2, f2] = [b1?, f1?, b2?, f2?];
        let point = text.pt().map_err(Fault::Error)?;
        let mut swapped = Vec::with_capacity(f2.0 - b1.0);
        for range in [b2..f2, f1..b2, b1..f1] {
            swapped.extend_from_slice(&text.internal_bytes(range).map_err(Fault::Error)?);
        }
        let places = self.transpose_places(index, s1..e2, b1..f2)?;
        self.vm.text_at_mut(index).and_then(|mut t| t.overwrite_moving(b1..f2, &swapped)).map_err(Fault::Error)?;
        self.transpose_properties(index, [b1, f1, b2, f2])?;
        // Point as a marker would move; LEAVE-MARKERS keeps its character.
        let moved = |at: i64| if leave_markers { at } else { transposed(at, span) };
        let new_pt = byte_at(self.vm.text_at(index).map_err(Fault::Error)?, moved(point))?;
        self.vm.text_at_mut(index).map_err(Fault::Error)?.set_point(new_pt);
        self.transpose_place(index, places, moved)?;
        self.vm.display_state.version += 1;
        Ok(())
    }

    fn transpose_properties(&mut self, index: usize, [b1, f1, b2, f2]: [ByteOffset; 4]) -> std::result::Result<(), Fault> {
        let splice_runs = |store: &crate::text::StoreBuf| -> Option<romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>> {
            if store.props_is_empty() {
                return None;
            }
            let mut runs = Vec::new();
            for r in [b2.0..f2.0, f1.0..b2.0, b1.0..f1.0] {
                for (seg, set) in store.prop_runs(r) {
                    runs.push((seg.len(), set.clone()));
                }
            }
            Some(romacs_store::Runs::from_runs(runs))
        };
        match self.vm.objects.entry_mut(index) {
            data::Object::Buffer(b) => {
                if let Some(runs) = splice_runs(b.store()) {
                    let uninterned = b.has_uninterned_key;
                    b.prop_splice(b1.0..f2.0, runs, uninterned);
                }
                Ok(())
            }
            data::Object::ByteBuffer(b) => {
                if let Some(runs) = splice_runs(b.store()) {
                    b.store_mut().splice_props(b1.0..f2.0, runs);
                }
                Ok(())
            }
            _ => Err(Fault::Error("buffer required".into())),
        }
    }

    /// `set_text_properties_1` clears the regions ARGS as given (from the
    /// first's start to the second's end when SPAN's lengths differ) before
    /// the graft: `set_properties` records each removed property of each run.
    fn record_regions_cleared(&mut self, index: usize, [a1, b1, a2, b2]: [i64; 4], [s1, e1, s2, e2]: [i64; 4]) -> std::result::Result<(), Fault> {
        if e1 - s1 == e2 - s2 {
            self.record_properties_cleared(index, a1, b1)?;
            self.record_properties_cleared(index, a2, b2)
        } else {
            self.record_properties_cleared(index, a1.min(b2), a1.max(b2))
        }
    }

    /// `set_properties`' undo records for clearing FROM..TO's properties:
    /// (nil PROP VALUE BEG . END) for each property of each run, in order.
    fn record_properties_cleared(&mut self, index: usize, from: i64, to: i64) -> std::result::Result<(), Fault> {
        if from == to || self.vm.undo_list_of(index) == Value::TRUE { return Ok(()); }
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let store = match text {
            TextRef::Multibyte(b) => b.store(),
            TextRef::Unibyte(b) => b.store(),
        };
        if store.props_is_empty() { return Ok(()); }
        let range = byte_at(text, from)?.0..byte_at(text, to)?.0;
        let mut runs = PropRuns::new();
        for (r, set) in store.prop_runs(range).filter(|(_, set)| !set.is_empty()) {
            let properties = set.props().iter()
                .map(|p| (crate::store_val::key_from_store(p.key), self.vm.store_pool.resolve(&p.value)))
                .collect();
            let start = text.position(ByteOffset(r.start)).map_err(Fault::Error)?;
            let end = text.position(ByteOffset(r.end)).map_err(Fault::Error)?;
            runs.push((start, end, properties));
        }
        for (beg, end, properties) in runs {
            for (key, value) in properties {
                self.vm.record_property_change(beg, end, key.symbol(), value).map_err(Fault::Error)?;
            }
        }
        Ok(())
    }

    /// The markers, overlay ends and sharing buffers' views inside the
    /// span, at their characters before the swap.
    fn transpose_places(&mut self, index: usize, span: std::ops::Range<i64>, bytes: std::ops::Range<ByteOffset>) -> Result<Vec<Place>, Fault> {
        let family = match self.vm.text_family(index) { f if f.is_empty() => vec![index], f => f };
        let buffers: Vec<Value> = family.iter().map(|&i| Value::reference(i + 1, 0)).collect();
        let mut members: Vec<usize> = family.iter().flat_map(|&i| self.vm.buffer_referrers(i)).collect();
        members.sort_unstable();
        members.dedup();
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let mut places = Vec::new();
        for i in members {
            match &self.vm.objects[i] {
                data::Object::Marker(m) if buffers.contains(&m.buffer) => {
                    let Some(anchor) = m.anchor else { continue };
                    let Some(byte) = text.markers().resolve(anchor) else { continue };
                    if bytes.contains(&ByteOffset(byte)) {
                        let at = text.position(ByteOffset(byte)).map_err(Fault::Error)?;
                        places.push(Place::Marker(anchor, m.bias, at));
                    }
                }
                data::Object::Overlay(o) if buffers.contains(&o.buffer) => {
                    let Some(id) = o.id else { continue };
                    let Some(store) = self.vm.overlay_store(o.buffer) else { continue };
                    let Some(r) = store.store().overlays().range(id) else { continue };
                    let at = |byte| TextRef::Multibyte(store).position(ByteOffset(byte)).map_err(Fault::Error);
                    let (a, z) = (at(r.start)?, at(r.end)?);
                    let inside = |c| c > span.start && c < span.end;
                    if inside(a) || inside(z) { places.push(Place::Overlay(o.buffer, Value::reference(i + 1, 0), a, z)); }
                }
                _ => {}
            }
        }
        for &other in family.iter().filter(|&&i| i != index) {
            let view = self.vm.text_at(other).map_err(Fault::Error)?;
            let (begv, zv) = view.bounds().map_err(Fault::Error)?;
            let positions = [begv, view.pt().map_err(Fault::Error)?, zv];
            if positions.iter().any(|c| span.contains(c)) { places.push(Place::View(other, positions)); }
        }
        // Saved match-data pins follow markers, with left bias.
        for (id, byte, _) in text.markers().between(bytes.start.0, bytes.end.0) {
            if id.origin == crate::match_save::PIN_ORIGIN && byte < bytes.end.0 {
                let at = text.position(ByteOffset(byte)).map_err(Fault::Error)?;
                places.push(Place::Marker(id, romacs_store::Bias::Left, at));
            }
        }
        Ok(places)
    }

    /// PLACES at their characters after the swap: markers and sharing
    /// buffers' views moved by MOVED, overlays where they were.
    fn transpose_place(&mut self, index: usize, places: Vec<Place>, moved: impl Fn(i64) -> i64) -> std::result::Result<(), Fault> {
        for place in places {
            match place {
                Place::Marker(anchor, bias, at) => {
                    let mut text = self.vm.text_at_mut(index).map_err(Fault::Error)?;
                    let to = byte_at(text.read(), moved(at))?;
                    text.set_marker(anchor, to.0, bias).map_err(Fault::Error)?;
                }
                Place::Overlay(buffer, overlay, a, z) => {
                    let Some(data::Object::Overlay(o)) = self.vm.object_if(overlay) else { continue };
                    let Some(id) = o.id else { continue };
                    let target = self.vm.overlay_store_mut(buffer).map_err(Fault::Error)?;
                    let text = TextRef::Multibyte(target);
                    let range = byte_at(text, a)?.0..byte_at(text, z)?.0;
                    crate::text::apply_store_overlay(target.store_mut(), id, romacs_store::OverlayEdit::Move { range })
                        .map_err(Fault::Error)?;
                }
                Place::View(other, view) => {
                    let text = self.vm.text_at(index).map_err(Fault::Error)?;
                    let [begv, pt, zv] = view.map(|c| byte_at(text, moved(c)));
                    let (begv, pt, zv) = (begv?, pt?, zv?);
                    // Moved apart, they still make a view: point inside its
                    // narrowing.  GNU fetches the three markers as they are,
                    // which can leave BEGV after ZV; Romacs keeps a view.
                    let (begv, zv) = (begv.min(zv), begv.max(zv));
                    if let data::Object::Buffer(b) = self.vm.objects.entry_mut(other) { b.set_view(begv..zv, pt.clamp(begv, zv)); }
                }
            }
        }
        Ok(())
    }
}
