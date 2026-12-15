//! Which function cells each compiled function expanded through: the macro
//! record (redesign/macro-invalidation §3.1). Compiles record the
//! `(slot, version)` of every macro cell, alias link and compiler-macro
//! handler they expand through into one stack of scopes; a function keeps
//! its scope's uses as its record (`Function::macros`). The queries read
//! the records: who expanded a cell (`romacs-who-macroexpands`) and what a
//! write to it would make stale. A write changes the cell's stamp.
//! Callers check their own stamps on entry after a cache miss. The
//! diagnostic scan runs only when a user queries the log.
use crate::{HashSet, Op, Value, Vm};

/// A function cell a compile expanded through: its symbol's slot, and the
/// cell's version (`Slot::version`) as the expansion read it.
pub(crate) type MacroUse = (usize, u64);

/// A forward call stays deferred until it can compile as an ordinary
/// call. An intervening macro must be resolved at the site, after the
/// preceding Lisp has run. The reached form itself checks cell stamps.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, romacs_snapshot::Snapshot)]
pub(crate) enum Dependency {
    Forward(usize),
    Cell(MacroUse),
}

/// How many writes `Invalidations::writes` keeps.
const LOG_LIMIT: usize = 64;

/// The open scopes' uses, each scope's after its start, and what the
/// records name.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct MacroRecord {
    uses: Vec<MacroUse>,
    refreshing: Vec<usize>,
    scopes: Vec<Scope>,
    /// `expand_macro`'s expansions since the runaway count was last reset:
    /// its own counter, which the deduplicated uses cannot be.
    pub(crate) expansions: usize,
    /// By slot: whether an installed record has named it. A hint, never
    /// cleared: a write to a slot it leaves clear makes nothing stale.
    named: Vec<bool>,
    /// How many open top-level scopes are pre-expanded: while none is, a
    /// function's record is its own uses alone.
    pre_expanded: usize,
    /// The uses of the request compile that closed last (`Vm::compile_entry`),
    /// sorted: the source cache's guard for it.
    pub(crate) request: Vec<MacroUse>,
    /// The cells Lisp expanders are about to run through, innermost last
    /// (`romacs--macro-capture`).
    captures: Vec<Capture>,
    pub(crate) invalidations: Invalidations,
}

/// The macro expansions and compilation records open on one turn.
pub(super) struct MacroActive {
    uses: Vec<MacroUse>,
    refreshing: Vec<usize>,
    scopes: Vec<Scope>,
    expansions: usize,
    pre_expanded: usize,
    request: Vec<MacroUse>,
    captures: Vec<Capture>,
}

impl MacroRecord {
    pub(super) fn take_active(&mut self) -> MacroActive {
        MacroActive {
            refreshing: std::mem::take(&mut self.refreshing),
            uses: std::mem::take(&mut self.uses),
            scopes: std::mem::take(&mut self.scopes),
            expansions: std::mem::take(&mut self.expansions),
            pre_expanded: std::mem::take(&mut self.pre_expanded),
            request: std::mem::take(&mut self.request),
            captures: std::mem::take(&mut self.captures),
        }
    }

    pub(super) fn restore_active(&mut self, active: MacroActive) {
        self.refreshing = active.refreshing;
        self.uses = active.uses;
        self.scopes = active.scopes;
        self.expansions = active.expansions;
        self.pre_expanded = active.pre_expanded;
        self.request = active.request;
        self.captures = active.captures;
    }
}

/// The cells a call about to run resolves through: those of SYMBOLS, read
/// when the capture opened and again after each autoload a call of one of
/// them loads, so they are the ones that run (`Vm::refresh_macro_captures`).
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
struct Capture {
    symbols: Vec<usize>,
    cells: Vec<MacroUse>,
}

#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
struct Scope {
    start: usize,
    late: HashSet<Dependency>,
    kind: ScopeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
enum ScopeKind {
    /// One function's compile. An eager nested lambda's closes into its
    /// parent's.
    Function,
    /// One request compile (`Vm::compile_entry`). Its root function, which
    /// runs once, keeps no record: its uses close into this scope, which
    /// keeps them as the request's (`MacroRecord::request`). DETACHED when it
    /// is an expander's own compile or one inside a function's: no scope
    /// above it then reaches past it.
    Request { detached: bool },
    /// A compile of its own inside another (a forced lazy body, a nested
    /// load): it records nothing, and no scope above it reaches past it.
    Detached,
    /// One top-level load form while it is expanded and run. It records
    /// only while HEADING, as its head is expanded (`MacroRecord::set_heading`), so
    /// it holds that form's own expansions, never its functions' or what its
    /// run expands. Pre-expanded once it records an expansion made while an
    /// expander deeper than EXPANDING ran (a `cl-macrolet` expanding its
    /// body): the functions compiled from it then take its uses too.
    Toplevel { expanding: usize, pre_expanded: bool, heading: bool },
}

/// The writes to named slots: how many, and the latest `LOG_LIMIT`, oldest
/// first.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Invalidations {
    pub(crate) events: u64,
    writes: Vec<Write>,
}

/// One write to a named slot: the version it replaced, and its symbol as it
/// was then, which a collected symbol's reused slot no longer names.
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
struct Write {
    slot: usize,
    version: u64,
    symbol: Named,
}

/// A logged symbol: by its slot while that slot can only ever name it (the
/// initial obarray's, which no collection reuses), else by its name alone.
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
pub(crate) enum Named {
    Interned(usize),
    Name(String),
}

/// What a panic leaves to undo (`Vm::catching`): the scopes and uses open
/// when it began, and the runaway count.
pub(crate) struct RecordMark {
    scopes: usize,
    uses: usize,
    expansions: usize,
    captures: usize,
    refreshing: usize,
}

/// One logged write as it reads now: the live functions it would make
/// stale, through how many rounds, the macros that joined it (their
/// expanders being stale themselves), and how long that scan took (0 where
/// no clock runs).
#[derive(Clone, Debug)]
pub(crate) struct Invalidation {
    pub(crate) symbol: Named,
    pub(crate) functions: usize,
    pub(crate) rounds: usize,
    pub(crate) joined: Vec<usize>,
    pub(crate) ns: u64,
}

/// A reusable walk over code trees (`Vm::reaches`): by function id, the
/// walk that last saw it.
struct Walk {
    seen: Vec<u32>,
    stamp: u32,
    functions: Vec<usize>,
    values: Vec<Value>,
    /// The closures this walk's cell reached, by index.
    closures: Vec<usize>,
}

impl Walk {
    fn new(functions: usize) -> Self {
        Self { seen: vec![0; functions], stamp: 0, functions: Vec::new(), values: Vec::new(), closures: Vec::new() }
    }
}

/// What a write to a slot reaches: the stale functions, sorted, the macro
/// slots that joined because a stale function is their expander or is
/// reachable from it, and the scan rounds.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Staleness {
    pub(crate) stale: Vec<usize>,
    pub(crate) joined: Vec<usize>,
    pub(crate) rounds: usize,
}

/// Whether RECORD, sorted, names SLOT (at VERSION when given).
fn names(record: &[MacroUse], slot: usize, version: Option<u64>) -> bool {
    let at = record.partition_point(|&(s, _)| s < slot);
    record[at..].iter().take_while(|&&(s, _)| s == slot).any(|&(_, v)| version.is_none_or(|version| v == version))
}

/// A and B, each sorted and free of duplicates, as one such record.
pub(crate) fn union(a: &[MacroUse], b: &[MacroUse]) -> Box<[MacroUse]> {
    if b.is_empty() {
        return a.into();
    }
    let mut all: Vec<MacroUse> = a.iter().chain(b).copied().collect();
    all.sort_unstable();
    all.dedup();
    all.into_boxed_slice()
}

/// Move SORTED's distinct entries to its front, in order: how many there are.
fn dedup_sorted(sorted: &mut [MacroUse]) -> usize {
    let mut kept = 0;
    for i in 0..sorted.len() {
        if kept == 0 || sorted[i] != sorted[kept - 1] {
            sorted[kept] = sorted[i];
            kept += 1;
        }
    }
    kept
}

impl MacroRecord {
    #[inline]
    fn open(&mut self, kind: ScopeKind) -> usize {
        self.scopes.push(Scope { start: self.uses.len(), late: HashSet::default(), kind });
        self.scopes.len() - 1
    }
    /// An eager nested function contributes its uses to its parent.
    #[inline]
    pub(super) fn open_function(&mut self) -> usize {
        self.open(ScopeKind::Function)
    }
    /// A nested load or forced lazy body compiles independently.
    pub(super) fn open_detached(&mut self) -> usize {
        self.open(ScopeKind::Detached)
    }
    /// Only a load form's own request inherits its expansions.
    pub(super) fn open_request(&mut self, expanding: usize) -> usize {
        let own = matches!(self.scopes.last(),
            Some(Scope { kind: ScopeKind::Toplevel { expanding: base, .. }, .. }) if *base == expanding);
        self.open(ScopeKind::Request { detached: !own })
    }
    pub(super) fn open_toplevel(&mut self, expanding: usize) -> usize {
        self.open(ScopeKind::Toplevel { expanding, pre_expanded: false, heading: false })
    }
    /// Close the scope at DEPTH and any left above it. A function's uses
    /// stay for its parent function or request. All others leave the stack.
    #[inline]
    pub(super) fn close(&mut self, depth: usize) {
        let Some(&Scope { kind, start, .. }) = self.scopes.get(depth) else { return };
        if self.pre_expanded != 0 {
            let flagged = self.scopes[depth..].iter().filter(|s| matches!(s.kind, ScopeKind::Toplevel { pre_expanded: true, .. })).count();
            self.pre_expanded -= flagged;
        }
        self.scopes.truncate(depth);
        if kind == ScopeKind::Function
            && self.scopes.last().is_some_and(|parent| matches!(parent.kind, ScopeKind::Function | ScopeKind::Request { .. }))
        {
            return;
        }
        if matches!(kind, ScopeKind::Request { .. }) {
            self.sort_uses_from(start);
            self.request.clear();
            self.request.extend_from_slice(&self.uses[start..]);
        }
        self.uses.truncate(start);
    }
    /// Whether the innermost scope is a request's root function's.
    fn compiles_request_root(&self) -> bool {
        let n = self.scopes.len();
        n >= 2 && self.scopes[n - 1].kind == ScopeKind::Function && matches!(self.scopes[n - 2].kind, ScopeKind::Request { .. })
    }
    /// Record the cells one expansion read. A local macro may read none.
    #[inline]
    pub(super) fn record_uses(&mut self, cells: &[MacroUse], expanding: usize) {
        if cells.is_empty() {
            return;
        }
        match self.scopes.last_mut() {
            Some(Scope { kind: ScopeKind::Function, .. }) => {}
            Some(Scope { kind: ScopeKind::Toplevel { expanding: base, pre_expanded, heading: true }, .. }) => {
                if !*pre_expanded && expanding > *base {
                    *pre_expanded = true;
                    self.pre_expanded += 1;
                }
            }
            Some(Scope { kind: ScopeKind::Detached | ScopeKind::Request { .. } | ScopeKind::Toplevel { heading: false, .. }, .. })
            | None => return,
        }
        self.uses.extend_from_slice(cells);
    }
    /// Sort and deduplicate only the closing scope's uses in place.
    fn sort_uses_from(&mut self, start: usize) {
        let tail = &mut self.uses[start..];
        if tail.len() > 1 {
            tail.sort_unstable();
            let kept = dedup_sorted(tail);
            self.uses.truncate(start + kept);
        }
    }
    /// The uses of the pre-expanded top-level forms around the innermost
    /// scope, out to the nearest detached one.
    fn inherited_uses(&self) -> Vec<MacroUse> {
        let mut inherited = Vec::new();
        if self.pre_expanded == 0 {
            return inherited;
        }
        for (i, scope) in self.scopes.iter().enumerate().rev() {
            match scope.kind {
                ScopeKind::Detached | ScopeKind::Request { detached: true } => break,
                ScopeKind::Toplevel { pre_expanded: true, .. } => {
                    let end = self.scopes.get(i + 1).map_or(self.uses.len(), |next| next.start);
                    inherited.extend_from_slice(&self.uses[scope.start..end]);
                }
                ScopeKind::Toplevel { .. } | ScopeKind::Function | ScopeKind::Request { detached: false } => {}
            }
        }
        inherited
    }
    fn function_scope(&mut self) -> Option<&mut Scope> {
        self.scopes.last_mut().filter(|s| s.kind == ScopeKind::Function)
    }
    /// A reached call depends on the exact cell that failed. A forward
    /// call waits for an ordinary function to become available.
    pub(super) fn record_late(&mut self, slot: usize, reached: Option<u64>) {
        if let Some(scope) = self.function_scope() {
            scope.late.insert(match reached {
                Some(version) => Dependency::Cell((slot, version)),
                None => Dependency::Forward(slot),
            });
        }
    }
    /// Inherit only the expander's observed cells, never its forward calls.
    fn record_expander(&mut self, macros: &[MacroUse], late: &[Dependency]) {
        let Some(scope) = self.function_scope() else { return };
        scope.late.extend(macros.iter().copied().map(Dependency::Cell));
        scope.late.extend(late.iter().copied().filter(|dep| matches!(dep, Dependency::Cell(_))));
    }
    /// A request root runs once. Its uses stay on the stack for the source
    /// cache. Other functions keep their own and inherited uses and late calls.
    pub(super) fn function_record(&mut self) -> (Box<[MacroUse]>, Box<[Dependency]>) {
        if self.compiles_request_root() {
            return Default::default();
        }
        let Some(scope) = self.function_scope() else { return Default::default() };
        let start = scope.start;
        let mut late: Vec<_> = scope.late.drain().collect();
        late.sort_unstable();
        self.sort_uses_from(start);
        let macros = union(&self.uses[start..], &self.inherited_uses());
        self.mark_named(&macros);
        (macros, late.into_boxed_slice())
    }
    /// A lazy body inherits only pre-expanded uses until it is forced.
    pub(super) fn lazy_record(&mut self) -> Box<[MacroUse]> {
        let mut inherited = self.inherited_uses();
        inherited.sort_unstable();
        inherited.dedup();
        self.mark_named(&inherited);
        inherited.into_boxed_slice()
    }
    fn mark_named(&mut self, record: &[MacroUse]) {
        for &(slot, _) in record {
            if self.named.len() <= slot {
                self.named.resize(slot + 1, false);
            }
            self.named[slot] = true;
        }
    }
    #[inline]
    pub(crate) fn named(&self, slot: usize) -> bool {
        self.named.get(slot).copied().unwrap_or(false)
    }
    /// Log a write to SLOT, SYMBOL's, which replaced VERSION.
    fn log_write(&mut self, slot: usize, version: u64, symbol: Named) {
        let log = &mut self.invalidations;
        log.events += 1;
        if log.writes.len() >= LOG_LIMIT {
            log.writes.remove(0);
        }
        log.writes.push(Write { slot, version, symbol });
    }
    pub(super) fn set_heading(&mut self, on: bool) {
        if let Some(Scope { kind: ScopeKind::Toplevel { heading, .. }, .. }) = self.scopes.last_mut() {
            *heading = on;
        }
    }
    pub(crate) fn mark(&self) -> RecordMark {
        RecordMark { refreshing: self.refreshing.len(), scopes: self.scopes.len(), uses: self.uses.len(), expansions: self.expansions, captures: self.captures.len() }
    }
    /// Back to MARK, dropping the scopes a panic left open.
    pub(crate) fn restore(&mut self, mark: &RecordMark) {
        self.scopes.truncate(mark.scopes);
        self.uses.truncate(mark.uses);
        self.refreshing.truncate(mark.refreshing);
        self.expansions = mark.expansions;
        self.captures.truncate(mark.captures);
        self.pre_expanded = self.scopes.iter().filter(|s| matches!(s.kind, ScopeKind::Toplevel { pre_expanded: true, .. })).count();
    }
}

impl Vm {
    /// A write to SLOT's cell, which replaced VERSION, that a record names
    /// (`MacroRecord::named`): logged, its symbol kept as it is now.
    pub(super) fn log_macro_write(&mut self, slot: usize, version: u64) {
        let symbol = if self.in_initial_obarray(slot) { Named::Interned(slot) } else { Named::Name(self.symbol_names[slot].clone()) };
        self.macro_record.log_write(slot, version, symbol);
    }
    /// Open a capture of the cells a call through SYMBOLS (slots) resolves
    /// through: its depth, for `close_macro_capture`.
    pub(crate) fn open_macro_capture(&mut self, symbols: Vec<usize>) -> usize {
        let cells = self.capture_cells(&symbols);
        self.macro_record.captures.push(Capture { symbols, cells });
        self.macro_record.captures.len() - 1
    }
    /// Close the capture at DEPTH and any left above it; when RECORD, the
    /// compile now running expanded through its cells.
    pub(crate) fn close_macro_capture(&mut self, depth: usize, record: bool) {
        let Some(capture) = self.macro_record.captures.get_mut(depth) else { return };
        let cells = std::mem::take(&mut capture.cells);
        self.macro_record.captures.truncate(depth);
        if record {
            self.macro_record.record_uses(&cells, self.mutator.expanding.len());
        }
    }
    /// A call of FUNCTION has just autoloaded its definition and is about
    /// to run it: each open capture through FUNCTION reads its cells again.
    pub(crate) fn refresh_macro_captures(&mut self, function: Value) {
        if self.macro_record.captures.is_empty() {
            return;
        }
        let Some(slot) = function.index_if(7).and_then(|i| i.checked_sub(1)) else { return };
        for i in 0..self.macro_record.captures.len() {
            if self.macro_record.captures[i].symbols.contains(&slot) {
                let cells = self.capture_cells(&self.macro_record.captures[i].symbols);
                self.macro_record.captures[i].cells = cells;
            }
        }
    }
    fn capture_cells(&self, symbols: &[usize]) -> Vec<MacroUse> {
        symbols.iter().flat_map(|&slot| self.alias_cells(slot)).collect()
    }
    /// Only code that ran during expansion can contribute indirect
    /// stamps. A captured callback may be stale and never get called.
    /// A helper rebuilding itself deliberately runs its previous code.
    #[inline]
    pub(super) fn record_expander_entry(&mut self, id: usize) {
        if !self.mutator.expanding.is_empty() {
            self.record_expander_cells(id);
        }
    }

    #[inline(never)]
    fn record_expander_cells(&mut self, id: usize) {
        let f = &self.functions[id];
        if f.macros.is_empty() && f.late.is_empty() || self.macro_record.compiles_request_root()
            || self.macro_record.refreshing.iter().any(|&anchor| self.current_code(anchor) == id)
        {
            return;
        }
        self.macro_record.record_expander(&f.macros, &f.late);
    }

    #[inline]
    pub(crate) fn current_code(&self, id: usize) -> usize {
        self.functions[id].current.unwrap_or(id)
    }

    pub(crate) fn needs_compile(&self, id: usize) -> bool {
        let f = &self.functions[self.current_code(id)];
        let changed = |&(slot, stamp): &MacroUse| self.slots[slot].version != stamp;
        f.lazy.is_some() || f.source.is_some() && (
            f.macros.iter().any(changed) || f.late.iter().any(|dep| match *dep {
                Dependency::Forward(slot) => !self.function_void(slot) && !self.call_is_macro(slot),
                Dependency::Cell(cell) => changed(&cell),
            })
        )
    }

    /// The direct-call caches already test the world's function-cell epoch.
    /// On a miss, validate just this callee. There is no global scan on
    /// either a definition or an entry, and an unrelated edit runs no Lisp.
    pub(crate) fn resolve_live(&mut self, id: usize) -> crate::Result<usize> {
        let version = self.current_code(id);
        let f = &self.functions[version];
        if f.lazy.is_some() {
            // REENTRY(force_lazy, held): the open compiler builder holds collection.
            self.force_lazy(version)?;
            return Ok(self.current_code(id));
        }
        let Some(source) = &f.source else { return Ok(version) };
        if !self.needs_compile(id) || self.macro_record.refreshing.contains(&id) {
            return Ok(version);
        }

        // Compile in a fresh request slot. A failure leaves the old stamps
        // stale for retry. A recursive expansion may already have published
        // a newer version, in which case its result wins.
        let replacement = f.unexpanded(source);
        let next = self.install_slot(replacement, true);
        // A self-hosted expander may call this definition while rebuilding
        // it. Such a call uses the last published body on this turn.
        self.macro_record.refreshing.push(id);
        // REENTRY(force_lazy, held): the builder holds collection and the replacement owns its source.
        let result = self.force_lazy(next);
        self.macro_record.refreshing.pop();
        result?;
        if self.current_code(id) == version {
            if id == version {
                self.request_code.obsolete.push(id);
            }
            let anchor = std::sync::Arc::make_mut(self.functions.change(id));
            anchor.current = Some(next);
            anchor.source = None;
        }
        Ok(self.current_code(id))
    }

    /// The ids of the functions whose record names one of SLOTS, each at
    /// its version when it has one.
    fn functions_naming(&self, slots: &[(usize, Option<u64>)]) -> Vec<usize> {
        self.functions.iter().enumerate()
            .filter(|(_, f)| !f.macros.is_empty() && slots.iter().any(|&(slot, version)| names(&f.macros, slot, version)))
            .map(|(id, _)| id)
            .collect()
    }
    /// Whether VALUE's code reaches a function of TARGETS: a closure's
    /// function, the functions its code makes closures of, and the same
    /// through the closures it captures (an advice wrapper's original).
    fn reaches(&self, value: Value, targets: &HashSet<usize>, walk: &mut Walk) -> bool {
        walk.stamp += 1;
        walk.values.clear();
        walk.closures.clear();
        walk.values.push(value);
        while let Some(value) = walk.values.pop() {
            let value = value.index_if(5).map_or(value, |cell| self.read_capture_cell(cell));
            let Some(index) = value.index_if(4) else { continue };
            let Some(closure) = self.closures.get(index) else { continue };
            if walk.closures.contains(&index) {
                continue;
            }
            walk.closures.push(index);
            walk.functions.clear();
            walk.functions.push(closure.function);
            while let Some(id) = walk.functions.pop() {
                if id >= walk.seen.len() || walk.seen[id] == walk.stamp {
                    continue;
                }
                walk.seen[id] = walk.stamp;
                let id = self.current_code(id);
                if targets.contains(&id) {
                    return true;
                }
                let f = &self.functions[id];
                walk.functions.extend(f.code.iter().filter_map(|op| match *op { Op::Closure(_, child, _) => Some(child), _ => None }));
                walk.functions.extend(f.pending.iter().flat_map(|body| body.children.iter().copied()));
            }
            walk.values.extend(closure.captures.iter().copied());
        }
        false
    }
    /// What a write to SLOT reaches: the functions whose record names it
    /// (at VERSION when given), then, round by round, those of each macro
    /// whose expander reaches a function found stale.
    pub(crate) fn staleness(&self, slot: usize, version: Option<u64>) -> Staleness {
        let mut stale: HashSet<usize> = HashSet::default();
        let (mut joined, mut rounds, mut frontier) = (vec![slot], 0, vec![(slot, version)]);
        let mut walk = None;
        while !frontier.is_empty() {
            rounds += 1;
            let before = stale.len();
            stale.extend(self.functions_naming(&frontier));
            if stale.len() == before {
                break;
            }
            let walk = walk.get_or_insert_with(|| Walk::new(self.functions.len()));
            frontier = self.slots.iter().enumerate()
                .filter(|&(m, cell)| !self.macros_inhibited && cell.is_macro() && !joined.contains(&m))
                .filter(|&(_, cell)| self.reaches(cell.function, &stale, walk))
                .map(|(m, cell)| (m, Some(cell.version)))
                .collect();
            joined.extend(frontier.iter().map(|&(m, _)| m));
        }
        joined.remove(0);
        joined.sort_unstable();
        let mut stale: Vec<usize> = stale.into_iter().collect();
        stale.sort_unstable();
        Staleness { stale, joined, rounds }
    }
    /// The logged writes (`Invalidations`), each with what it would make
    /// stale now.
    pub(crate) fn macro_invalidations(&self) -> (u64, Vec<Invalidation>) {
        let log = &self.macro_record.invalidations;
        // Newest first, so the latest write's scan is timed cold.
        let resolved = log.writes.iter().rev().map(|&Write { slot, version, ref symbol }| {
            let started = crate::host::stat_clock();
            let reach = self.staleness(slot, Some(version));
            // HOST(Instant::now, pure): the scan's own clock, running only once
            // `host::stat_clock` started it, which no world builder does
            let ns = started.map_or(0, |at| u64::try_from(std::time::Instant::now().duration_since(at).as_nanos()).unwrap_or(u64::MAX));
            Invalidation { symbol: symbol.clone(), functions: reach.stale.len(), rounds: reach.rounds, joined: reach.joined, ns }
        });
        let mut resolved: Vec<Invalidation> = resolved.collect();
        resolved.reverse();
        (log.events, resolved)
    }
    /// The slots of the symbols whose function cell reaches a function that
    /// expanded through SLOT's cell, or, when TRANSITIVE, one that a write
    /// to SLOT would make stale; sorted by name.
    pub(crate) fn who_macroexpands(&self, slot: usize, transitive: bool) -> Vec<usize> {
        let stale: HashSet<usize> = if transitive {
            self.staleness(slot, None).stale.into_iter().collect()
        } else {
            self.functions_naming(&[(slot, None)]).into_iter().collect()
        };
        if stale.is_empty() {
            return Vec::new();
        }
        let mut walk = Walk::new(self.functions.len());
        let mut callers: Vec<usize> = (0..self.slots.len())
            .filter(|&s| self.slots[s].function.index_if(4).is_some())
            .filter(|&s| self.reaches(self.slots[s].function, &stale, &mut walk))
            .collect();
        callers.sort_by(|a, b| self.symbol_names[*a].cmp(&self.symbol_names[*b]));
        callers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_finds_a_slot_at_any_or_one_version() {
        let record = [(1, 4), (3, 1), (3, 2), (7, 0)];
        assert!(names(&record, 3, None));
        assert!(names(&record, 3, Some(2)));
        assert!(!names(&record, 3, Some(5)));
        assert!(!names(&record, 2, None));
        assert!(!names(&[], 2, None));
    }

    #[test]
    fn a_function_scope_closes_into_its_parent_function_only() {
        let mut record = MacroRecord::default();
        let outer = record.open_function();
        record.record_uses(&[(1, 0)], 0);
        let inner = record.open_function();
        record.record_uses(&[(2, 0)], 0);
        record.record_uses(&[(2, 0)], 0);
        assert_eq!(record.function_record().0.as_ref(), &[(2, 0)]);
        record.close(inner);
        assert_eq!(record.function_record().0.as_ref(), &[(1, 0), (2, 0)]);
        let detached = record.open_detached();
        let forced = record.open_function();
        record.record_uses(&[(9, 0)], 0);
        record.close(forced);
        record.close(detached);
        assert_eq!(record.function_record().0.as_ref(), &[(1, 0), (2, 0)]);
        record.close(outer);
        assert!(record.uses.is_empty() && record.scopes.is_empty());
    }

    #[test]
    fn a_top_level_form_records_only_while_its_head_expands() {
        let mut record = MacroRecord::default();
        record.open_toplevel(0);
        record.record_uses(&[(1, 0)], 0);
        record.set_heading(true);
        record.record_uses(&[], 1);
        assert_eq!(record.pre_expanded, 0, "a local macro read no cells");
        record.record_uses(&[(2, 0)], 1);
        record.set_heading(false);
        record.record_uses(&[(3, 0)], 1);
        assert_eq!(record.uses, vec![(2, 0)], "its run records nothing");
        assert_eq!(record.pre_expanded, 1);
    }

    #[test]
    fn a_panic_leaves_the_record_as_it_was() {
        let mut vm = Vm::new();
        let caught = vm.catching(|vm| {
            vm.macro_record.open_function();
            vm.macro_record.record_uses(&[(1, 0)], 0);
            vm.macro_record.expansions = 7;
            std::panic::panic_any("in a compile")
        });
        assert!(caught.is_err());
        assert!(vm.macro_record.scopes.is_empty() && vm.macro_record.uses.is_empty() && vm.macro_record.expansions == 0);
    }

    #[test]
    fn a_request_keeps_its_root_s_uses_as_its_own() {
        let mut record = MacroRecord::default();
        let request = record.open_request(0);
        record.record_uses(&[(4, 0)], 0);
        let root = record.open_function();
        assert!(record.compiles_request_root());
        record.record_uses(&[(3, 1)], 0);
        record.record_late(4, None);
        let lambda = record.open_function();
        assert!(!record.compiles_request_root());
        record.record_uses(&[(2, 0)], 0);
        record.record_late(7, Some(1));
        record.record_late(6, None);
        record.record_expander(&[(7, 1)], &[Dependency::Forward(9), Dependency::Cell((5, 3))]);
        let (macros, late) = record.function_record();
        assert_eq!(macros.as_ref(), &[(2, 0)]);
        assert_eq!(late.as_ref(), &[Dependency::Forward(6), Dependency::Cell((5, 3)), Dependency::Cell((7, 1))]);
        record.close(lambda);
        let (macros, late) = record.function_record();
        assert!(macros.is_empty() && late.is_empty());
        assert!(record.named(2) && !record.named(3));
        record.close(root);
        record.close(request);
        assert_eq!(record.request, vec![(2, 0), (3, 1)], "the request's own scope records nothing");
        assert!(record.uses.is_empty() && record.scopes.is_empty());
    }

    #[test]
    fn only_pre_expanded_top_level_forms_are_inherited() {
        let mut record = MacroRecord::default();
        let plain = record.open_toplevel(0);
        record.set_heading(true);
        record.record_uses(&[(5, 0)], 0);
        record.open_toplevel(0);
        record.set_heading(true);
        record.record_uses(&[(6, 1)], 1);
        record.set_heading(false);
        let nested = record.open_request(1);
        assert!(record.lazy_record().is_empty(), "the expander's request is detached");
        record.close(nested);
        record.open_request(0);
        record.open_function();
        record.open_function();
        record.record_uses(&[(7, 0)], 1);
        assert_eq!(record.inherited_uses(), vec![(6, 1)], "only the form an expander's expansion ran in");
        assert_eq!(record.lazy_record().as_ref(), &[(6, 1)]);
        assert_eq!(record.function_record().0.as_ref(), &[(6, 1), (7, 0)]);
        record.open_detached();
        record.record_uses(&[(8, 0)], 1);
        assert!(record.inherited_uses().is_empty());
        record.close(plain);
        assert!(record.uses.is_empty() && record.scopes.is_empty() && record.pre_expanded == 0);
    }
}
