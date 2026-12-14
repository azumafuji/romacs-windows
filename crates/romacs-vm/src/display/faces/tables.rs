//! Each cache and in-progress redisplay owns one reference to a palette.
//! The table itself stays on the VM thread, even during a nested redisplay.
use super::FaceTable;
use crate::display::{DisplayState, ShownText};
use romacs_face::{Attribute, AttrsBuilder, Base, BoundedDatum, Slot as FaceSlot, Value as FaceValue};
use std::collections::{BTreeMap, HashMap};

/// A face table's id as the caches and the display code using the table
/// hold it, counted: `DisplayState` keeps the table while anything holds
/// its id, so a table a face change let go stays the same table for the
/// code still using it (a publication's Lisp, a nested frame). Only the id
/// is shared, never the table, which `DisplayState` alone owns.
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
pub(crate) struct TableRef {
    id: std::sync::Arc<u64>,
}

impl TableRef {
    pub(crate) fn id(&self) -> u64 {
        *self.id
    }
    /// Whether anything but `DisplayState`'s own ref holds the table.
    fn held(&self) -> bool {
        std::sync::Arc::strong_count(&self.id) > 1
    }
}

/// Caches and nested redisplays hold counted ids. Dropping a cache frees
/// just the tables no one still uses, without a second list of retired ids.
#[derive(romacs_snapshot::Snapshot)]
pub(crate) struct Tables {
    pub(super) base: Base,
    /// The face primitives' interned symbols and slot indices.
    pub(crate) keys: crate::prim::FaceKeys,
    /// Absolute heights for function-valued `:height`, resolved at set time.
    pub(crate) heights: BTreeMap<String, i64>,
    pub(super) last_id: u64,
    live: Vec<(TableRef, FaceTable)>,
    /// Each frame's plain faces. Every terminal on it has its own palette.
    pub(super) by_frame: HashMap<(u64, Option<u64>), TableRef>,
    /// Eight most recently created remappings, keyed by revision, alist,
    /// window filter values and the table's frame.
    pub(super) remapped: Vec<(u64, BoundedDatum, Vec<Option<romacs_face::Datum>>, TableRef)>,
}

impl Default for Tables {
    fn default() -> Self {
        Self {
            base: Self::initial_base(),
            keys: crate::prim::FaceKeys::EMPTY,
            heights: BTreeMap::new(),
            last_id: 0,
            live: Vec::new(),
            by_frame: HashMap::new(),
            remapped: Vec::new(),
        }
    }
}

impl Tables {
    /// What lies beneath the default face before any frame sets it: every
    /// attribute absolute.
    fn initial_base() -> Base {
        let mut attrs = AttrsBuilder::default();
        for a in Attribute::ALL {
            let v = match a {
                Attribute::Family => FaceValue::Str("Liberation Mono".into()),
                Attribute::Foundry => FaceValue::Str("unspecified".into()),
                Attribute::Foreground | Attribute::DistantForeground => {
                    FaceValue::Str("#ffffff".into())
                }
                Attribute::Background => FaceValue::Str("#000000".into()),
                Attribute::Height => FaceValue::Height(romacs_face::Height::Absolute(150)),
                Attribute::Width | Attribute::Weight | Attribute::Slant => {
                    FaceValue::Symbol("normal".into())
                }
                _ => FaceValue::Bool(false),
            };
            attrs.set(a, FaceSlot::Set(v));
        }
        Base::new(attrs.build()).expect("absolute frame base")
    }

    pub(super) fn get(&self, table: &TableRef) -> &FaceTable {
        match self.live.iter().find(|(own, _)| std::sync::Arc::ptr_eq(&own.id, &table.id)) {
            Some((_, found)) => found,
            None => unreachable!("a table lives while its id is held"),
        }
    }

    pub(super) fn adopt(&mut self, table: FaceTable) -> TableRef {
        self.reap();
        let held = TableRef { id: std::sync::Arc::new(table.id) };
        self.live.push((held.clone(), table));
        held
    }

    pub(super) fn reap(&mut self) {
        self.live.retain(|(own, _)| own.held());
    }

    pub(in crate::display) fn clear(&mut self) {
        self.by_frame.clear();
        self.remapped.clear();
        self.reap();
    }

    pub(super) fn end_terminal(&mut self, session: u64) {
        self.by_frame.retain(|&(_, own), _| own != Some(session));
        self.reap();
    }

    pub(in crate::display) fn forget_window(&self, id: u64) {
        for (_, table) in &self.live { table.showing(id, None); }
    }

    /// Note how many distinct faces of its table WINDOW's whole text SHOWN
    /// shows, and that it shows none of any other table's
    /// (`FaceTable::shown`).
    pub(in crate::display) fn note_shown(&self, window: u64, shown: &ShownText) {
        let faces: std::collections::HashSet<u32> = shown.text.face_runs.iter().map(|run| run.face.0).collect();
        for (own, table) in &self.live {
            table.showing(window, (own.id() == shown.table.id()).then_some(faces.len()));
        }
    }
}

impl DisplayState {
    /// Whether TABLE takes more faces: it is under its limit or twice what
    /// its windows show (`FaceTable::shown`), or rows kept for the
    /// redisplay under way show in it (`shown_rows`).
    pub(super) fn table_serves(&self, table: &TableRef) -> bool {
        let faces = self.faces.get(table);
        faces.len() < FACE_TABLE_LIMIT || faces.len() < 2 * faces.shown.borrow().1
            || self.walks.values().any(|walk| walk.shows_in(table))
    }
}

/// More faces than a screen shows in a long while: a table past this, and
/// past twice what a window showed through it, is dropped, so one that
/// outlives many distinct merged faces stays small, and one a screen of
/// more faces than this fills is not made again at each redisplay
/// (`DisplayState::table_serves`).
const FACE_TABLE_LIMIT: usize = 4096;

#[cfg(test)]
mod table_tests {
    use super::{FACE_TABLE_LIMIT, TableRef};
    use crate::Vm;
    use romacs_layout_input::{Face, FaceHandle};

    /// Distinct faces added to TABLE until it holds N.
    fn fill(vm: &Vm, table: &TableRef, n: usize) {
        let faces = vm.face_table(table);
        let default = faces.face(FaceHandle(0));
        for i in faces.len()..n {
            let [_, a, b, c] = u32::try_from(i).unwrap_or(u32::MAX).to_be_bytes();
            faces.add(Face { foreground: [a, b, c], ..default.clone() });
        }
    }

    /// A screen of more faces than the limit realizes them once, not at
    /// each redisplay: the table it filled serves on while a window shows
    /// them, until it holds twice what shows; once that text leaves view,
    /// the table goes.
    #[test]
    fn a_full_table_serves_while_a_window_shows_its_faces() {
        let mut vm = Vm::new();
        vm.set_gc_stress(0);
        let dense = FACE_TABLE_LIMIT + 1;
        let table = vm.display_faces().unwrap();
        fill(&vm, &table, dense);
        vm.face_table(&table).showing(1, Some(dense));
        assert_eq!(vm.display_faces().unwrap().id(), table.id(), "a screen's worth past the limit stays");
        fill(&vm, &table, 2 * dense);
        let next = vm.display_faces().unwrap();
        assert_ne!(next.id(), table.id(), "twice a screen's worth goes");
        fill(&vm, &next, dense);
        vm.face_table(&next).showing(1, Some(dense));
        assert_eq!(vm.display_faces().unwrap().id(), next.id(), "the dense text still shows");
        vm.face_table(&next).showing(1, Some(2));
        assert_ne!(vm.display_faces().unwrap().id(), next.id(), "a plain text in its place lets it go");
    }

    /// A face change lets the cached tables go: one nothing holds goes at once;
    /// one display code still holds stays the same table until it lets go, then
    /// goes when the next table is made (lanes/s2-send S8d).
    #[test]
    fn a_face_table_lives_while_held_and_no_longer() {
        let mut vm = Vm::new();
        vm.set_gc_stress(0);
        let unheld = vm.display_faces().unwrap().id();
        vm.display_state.faces_changed();
        assert!(!vm.display_state.faces.live.iter().any(|(own, _)| own.id() == unheld), "a table nothing holds goes with the cache");
        let held = vm.display_faces().unwrap();
        let handle = vm.named(vm.face_table(&held), "default").unwrap();
        vm.display_state.faces_changed();
        assert_eq!(vm.face_table(&held).face(handle), vm.face_table(&held).face(FaceHandle(0)), "the held table stays itself");
        let id = held.id();
        drop(held);
        let next = vm.display_faces().unwrap();
        assert_ne!(next.id(), id);
        assert!(!vm.display_state.faces.live.iter().any(|(own, _)| own.id() == id), "let go, it goes when the next table is made");
        // However often faces change between frames, only what is held stays.
        drop(next);
        for _ in 0..100 {
            let _table = vm.display_faces().unwrap();
            vm.display_state.faces_changed();
        }
        let [(last, _)] = vm.display_state.faces.live.as_slice() else { panic!("only the last table remains") };
        assert!(!last.held(), "the frame dropped its final hold");
        let retired = last.id();
        let next = vm.display_faces().unwrap();
        let [(kept, _)] = vm.display_state.faces.live.as_slice() else { panic!("the next table reaps the last") };
        assert_ne!(kept.id(), retired);
        assert!(kept.held() && kept.id() == next.id());
    }

    #[test]
    fn closing_a_terminal_releases_only_its_tables_on_every_frame() {
        let mut vm = Vm::new();
        vm.set_gc_stress(0);
        let frame = vm.painted_frame_id();
        let other = frame + 1;
        let plain = vm.frame_faces(frame).unwrap().id();
        let held = vm.plain_faces(frame, Some(1)).unwrap();
        let freed = vm.plain_faces(other, Some(1)).unwrap().id();
        let peer = vm.plain_faces(frame, Some(2)).unwrap().id();
        vm.display_state.faces.end_terminal(1);
        assert_eq!(vm.face_table(&held).id, held.id());
        assert!(!vm.display_state.faces.live.iter().any(|(t, _)| t.id() == freed));
        assert_eq!(vm.frame_faces(frame).unwrap().id(), plain);
        assert_eq!(vm.plain_faces(frame, Some(2)).unwrap().id(), peer);
        assert_ne!(vm.plain_faces(frame, Some(1)).unwrap().id(), held.id());
    }
}
