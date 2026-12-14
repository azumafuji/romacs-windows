//! A non-collecting view of live syntax, buffer text and the quit probe.
use super::{CharOffset, Pos, Value, Vm, data, scan, syntax_word};
use super::super::quit_poll::POLL_STEPS;

pub(super) enum Body<'a> {
    /// The text and, when the scan honours them, a reader of its
    /// `syntax-table` properties.
    Multibyte(&'a crate::text::Text, Option<crate::store_val::StoreKeyReader<'a>>),
    Unibyte(&'a crate::bytes::ByteBuffer, Option<crate::store_val::StoreKeyReader<'a>>),
}

#[cfg(test)]
thread_local! {
    /// The syntax reads of every `View` on this thread.
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The characters every `View` on this thread passed without a read.
    pub(super) static PASSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The current buffer as `crate::syntax_scan::Text`. Every read is live: a
/// scan stopped for Lisp goes on where it stopped, so it reads no position
/// twice.
pub(super) struct View<'a> {
    vm: &'a Vm,
    pub(super) body: Body<'a>,
    table: crate::char_table::TableReader<'a>,
    properties: bool,
    /// The codes of the ASCII characters this scan has read, each `UNREAD`
    /// until then: an entry is a cons a program may alter without writing
    /// the table, so its code is read from it once a scan, during which no
    /// program runs.
    // CELL(Plain)
    ascii: [std::cell::Cell<i32>; 128],
    /// The last non-ASCII character read, as (byte, code): a scan reads
    /// a character and then its syntax at one position, and decoding one
    /// costs more than this check.
    // CELL(Plain)
    last: std::cell::Cell<(usize, u32)>,
    /// The chunk of text the scan is in, as (its first byte, its bytes):
    /// a chunk never splits a character, so each read inside it decodes
    /// in place instead of finding its chunk again.
    // CELL(Plain)
    window: std::cell::Cell<(usize, &'a [u8])>,
    /// Whether a step asks the quit probe (`Text::stop_due`,
    /// `Vm::native_stop_due`), and the steps left before it asks: 1 once a
    /// pass stopped for it.
    stop: bool,
    // CELL(Plain)
    countdown: std::cell::Cell<u32>,
    /// A forward list scan's first run hands over to the summaries at the
    /// countdown's first end (`Listing`): 0 off, 1 armed, 2 handed over.
    // CELL(Plain)
    handover: std::cell::Cell<u8>,
}

/// The UTF-8 width of the character whose first byte is LEAD.
fn utf8_width(lead: u8) -> usize {
    match lead { 0..0x80 => 1, 0xc0..0xe0 => 2, 0xe0..0xf0 => 3, _ => 4 }
}

/// The text of the multibyte buffer being scanned.
pub(super) fn buffer_text(buffer: &data::Object) -> &crate::text::Text {
    match buffer {
        data::Object::Buffer(b) => b,
        _ => unreachable!("a multibyte buffer"),
    }
}

/// A syntax property may be a cons Lisp can change without editing the text.
/// Mark its table entry once per property generation. A later store into any
/// marked cell invalidates summaries that used syntax properties.
pub(super) fn watch_syntax_properties(
    text: &crate::text::TextBody,
    pool: &crate::store_val::StorePool,
    conses: &mut crate::table::Table<(Value, Value)>,
    stop: &crate::quit::NativeStop,
) -> Result<(), crate::quit::Stopped> {
    let key = crate::store_val::store_key(crate::properties::Key::SYNTAX_TABLE);
    if !text.store().has_prop_key(key) { return Ok(()); }
    let mut steps = crate::quit::Steps::default();
    for (_, props) in text.store().prop_runs(0..text.len_bytes()) {
        if steps.tick() && stop.due() { return Err(crate::quit::Stopped); }
        let Some(prop) = props.get(key) else { continue };
        if let Some(i) = pool.resolve(&prop.value).index_if(3).filter(|&i| i < conses.len()) {
            conses.watch.watch(i, crate::list_index::Kind::Syntax as usize);
        }
    }
    Ok(())
}

/// What `View::ascii` holds for a character not read yet: no syntax code,
/// which is a class and flags in the low 24 bits.
const UNREAD: i32 = i32::MIN;

/// `SYNTAX_WITH_FLAGS` of C in TABLE: the car of its (CODE . MATCH) entry.
pub(super) fn entry_code(vm: &Vm, table: &crate::char_table::TableReader<'_>, c: u32) -> i32 {
    cons_code(vm, table.get(c).unwrap_or(Value::NIL))
}
pub(super) fn cons_code(vm: &Vm, entry: Value) -> i32 {
    if !entry.tag_is(3) { return scan::SWHITESPACE; }
    vm.cons_pair(entry).ok().and_then(|(code, _)| code.integer_value()).map_or(0, syntax_word)
}

impl<'a> View<'a> {
    /// A step that asks the probe: the countdown starts again.
    #[cold]
    #[inline(never)]
    fn stop_now(&self) -> bool {
        self.countdown.set(POLL_STEPS);
        if self.handover.get() == 1 {
            self.handover.set(2);
            return true;
        }
        self.stop && self.vm.native_stop_due()
    }
    #[inline]
    pub(super) fn new(vm: &'a Vm, index: usize, table: Value, properties: bool, stop: bool) -> Self {
        let body = match &vm.objects[index] {
            data::Object::Buffer(b) => {
                let text: &crate::text::Text = b;
                Body::Multibyte(text, properties.then(|| crate::store_val::StoreKeyReader::new_cached(text.store().props(), &vm.store_pool, crate::properties::Key::SYNTAX_TABLE, text.syntax_unset_cache())))
            }
            data::Object::ByteBuffer(b) => {
                Body::Unibyte(b, properties.then(|| crate::store_val::StoreKeyReader::new(b.store().props(), &vm.store_pool, crate::properties::Key::SYNTAX_TABLE)))
            }
            _ => unreachable!("buffer_index validates"),
        };
        Self {
            vm, body, table: vm.char_table_reader(table), properties,
            // One value throughout, which fills as one block: a closure
            // called for each slot, or a tag stored in each, cost more
            // than a short scan.
            ascii: [const { std::cell::Cell::new(UNREAD) }; 128],
            last: std::cell::Cell::new((usize::MAX, 0)),
            window: std::cell::Cell::new((0, &[])),
            stop,
            countdown: std::cell::Cell::new(if stop { POLL_STEPS } else { u32::MAX }),
            handover: std::cell::Cell::new(0),
        }
    }
    pub(super) fn entry_stop_due(&self) -> bool {
        self.stop && self.vm.entry_stop_due()
    }

    pub(super) fn arm_handover(&self, left: u32) {
        self.handover.set(1);
        self.countdown.set(left);
    }

    pub(super) fn take_handover(&self) -> (bool, u32) {
        (self.handover.replace(0) == 2, self.countdown.get())
    }

    /// The bytes from BYTE to the end of its chunk, the window moved
    /// forward onto it when BYTE lies outside; empty at the end.
    #[inline]
    fn ahead(&self, t: &'a crate::text::Text, byte: usize) -> &'a [u8] {
        let (base, bytes) = self.window.get();
        if byte >= base && byte < base + bytes.len() {
            return &bytes[byte - base..];
        }
        let bytes = t.chunk_from(byte);
        self.window.set((byte, bytes));
        bytes
    }
    /// The start of the character before byte END (END > 0, a character
    /// boundary), the window moved back onto its chunk when needed.
    #[inline]
    fn start_before(&self, t: &'a crate::text::Text, end: usize) -> usize {
        let (mut base, mut bytes) = self.window.get();
        if !(end > base && end <= base + bytes.len()) {
            let (chunk, start) = t.chunk_before(end);
            if chunk.is_empty() {
                return t.char_start_before(end);
            }
            (base, bytes) = (start, chunk);
            self.window.set((base, bytes));
        }
        crate::text::char_start_in(bytes, base, end)
    }
    /// The bytes from BYTE to the end of its chunk in a unibyte buffer.
    #[inline]
    fn ahead_unibyte(&self, b: &'a crate::bytes::ByteBuffer, byte: usize) -> &'a [u8] {
        let (base, bytes) = self.window.get();
        if byte >= base && byte < base + bytes.len() {
            return &bytes[byte - base..];
        }
        let bytes = b.chunk_from(byte);
        self.window.set((byte, bytes));
        bytes
    }
    #[inline]
    fn len(&self) -> usize {
        match self.body {
            Body::Multibyte(t, _) => t.len_bytes(),
            Body::Unibyte(b, _) => b.len_bytes(),
        }
    }
    /// `SYNTAX_WITH_FLAGS` of C, the character at AT: its `syntax-table`
    /// property's when the scan honours them, else the table's.
    #[inline]
    fn syntax_of(&self, c: u32, at: Pos) -> i32 {
        #[cfg(test)]
        READS.with(|n| n.set(n.get() + 1));
        if self.properties
            && let Some(value) = self.property(at.byte) {
            if self.vm.is_syntax_table(value) { return cons_code(self.vm, self.vm.char_table_get(value, c as usize).unwrap_or(Value::NIL)); }
            if value.tag_is(3) { return cons_code(self.vm, value); }
        }
        scan::Text::table_syntax(self, c)
    }
    #[inline]
    fn property(&self, byte: usize) -> Option<Value> {
        match self.body {
            Body::Multibyte(_, ref reader) | Body::Unibyte(_, ref reader) => reader.as_ref()?.get(byte),
        }
    }
}

impl scan::Text for View<'_> {
    fn stop_uncounted(&self) -> bool {
        self.stop && self.vm.native_stop_due()
    }
    #[inline]
    fn stop_due(&self) -> bool {
        let left = self.countdown.get();
        if left > 1 {
            self.countdown.set(left - 1);
            return false;
        }
        self.stop_now()
    }
    #[inline]
    fn char_at(&self, at: Pos) -> u32 {
        match self.body {
            Body::Multibyte(t, _) => {
                let bytes = self.ahead(t, at.byte);
                if let Some(&lead) = bytes.first()
                    && lead < 0x80
                {
                    return u32::from(lead);
                }
                let (byte, code) = self.last.get();
                if byte == at.byte { return code; }
                let code = t.store_text().code_at(at.byte).unwrap_or(0);
                self.last.set((at.byte, code));
                code
            }
            Body::Unibyte(b, _) => self.ahead_unibyte(b, at.byte).first().map_or(0, |&byte| {
                if byte < 128 { u32::from(byte) } else { u32::from(byte) + crate::lstring::BYTE8_OFFSET }
            }),
        }
    }
    #[inline]
    fn inc(&self, at: Pos) -> Pos {
        let width = match self.body {
            // A placeholder's UTF-8 width is its raw byte's internal width.
            Body::Multibyte(..) if at.byte >= self.len() => 1,
            Body::Multibyte(t, _) => match self.ahead(t, at.byte).first() {
                Some(&lead) if lead < 0x80 => 1,
                Some(&lead) => utf8_width(lead),
                None => t.char_width_at(at.byte).max(1),
            },
            Body::Unibyte(..) => 1,
        };
        Pos { char: at.char + 1, byte: at.byte + width }
    }
    #[expect(clippy::inline_always, reason = "the backward scans' step: LLVM stopped inlining it once those loops carried a quit poll, +5 % on forward-comment")]
    #[inline(always)]
    fn dec(&self, at: Pos) -> Pos {
        let mut byte = at.byte.saturating_sub(1).min(self.len());
        if let Body::Multibyte(t, _) = self.body && byte < self.len() {
            byte = self.start_before(t, byte + 1);
        }
        Pos { char: at.char - 1, byte }
    }
    #[inline]
    fn pos(&self, charpos: i64) -> Pos {
        match self.body {
            Body::Multibyte(t, _) => {
                let offset = CharOffset::clipped(charpos, t.len_chars());
                let byte = t.byte_of_char(offset).map_or(t.len_bytes(), |b| b.0);
                Pos { char: offset.position(), byte }
            }
            Body::Unibyte(b, _) => {
                let offset = CharOffset::clipped(charpos, b.len_bytes());
                Pos { char: offset.position(), byte: offset.0 }
            }
        }
    }
    #[inline]
    fn syntax(&self, at: Pos) -> i32 {
        self.read(at).1
    }
    #[inline]
    fn read(&self, at: Pos) -> (u32, i32) {
        let c = self.char_at(at);
        (c, self.syntax_of(c, at))
    }
    #[inline]
    fn table_syntax(&self, c: u32) -> i32 {
        let Some(memo) = self.ascii.get(c as usize) else { return entry_code(self.vm, &self.table, c) };
        let read = memo.get();
        if read != UNREAD {
            return read;
        }
        let code = entry_code(self.vm, &self.table, c);
        memo.set(code);
        code
    }
    #[inline]
    fn pass(&self, at: Pos, limit: i64, plain: impl Fn(u8, i32) -> bool) -> scan::Passed {
        let nothing = scan::Passed { to: at, last: None, before: None };
        let Body::Multibyte(text, ref reader) = self.body else { return nothing };
        // An armed handover counts each character passed as a step, so the
        // summaries take over where a char-by-char scan would have.
        let armed = self.handover.get() == 1;
        let limit = if armed { limit.min(at.char + i64::from(self.countdown.get()) - 1) } else { limit };
        let accepts = |byte: u8| byte < 0x80 && plain(byte, self.table_syntax(u32::from(byte)));
        // Most runs in code are short: one that ends at once reads no more.
        if at.char >= limit || !self.ahead(text, at.byte).first().is_some_and(|&byte| accepts(byte)) {
            return nothing;
        }
        let (mut pos, mut last, mut before) = (at, None, None);
        while pos.char < limit {
            // Only where the table alone gives the syntax.
            let unset_until = reader.as_ref().map_or(usize::MAX, |reader| reader.unset_until(pos.byte));
            let room = (unset_until.saturating_sub(pos.byte)).min(usize::try_from(limit - pos.char).unwrap_or(usize::MAX));
            let piece = self.ahead(text, pos.byte);
            if room == 0 || piece.is_empty() {
                break;
            }
            let bytes = &piece[..piece.len().min(room)];
            let count = bytes.iter().position(|&byte| {
                let plain = accepts(byte);
                if plain { (before, last) = (last, Some(byte)); }
                !plain
            });
            let (count, whole) = (count.unwrap_or(bytes.len()), count.is_none());
            // ASCII: as many characters as bytes.
            pos = Pos { char: pos.char + i64::try_from(count).expect("a run inside the text"), byte: pos.byte + count };
            if !whole {
                break;
            }
            // A run over many chunks stops for the quit probe, which the
            // scan's next step then answers (`stop_due`).
            if self.stop && self.vm.native_stop_due() {
                self.countdown.set(1);
                break;
            }
        }
        if armed {
            let passed = u32::try_from(pos.char - at.char).unwrap_or(u32::MAX);
            self.countdown.set(self.countdown.get().saturating_sub(passed).max(1));
        }
        #[cfg(test)]
        PASSED.with(|n| n.set(n.get() + usize::try_from(pos.char - at.char).unwrap_or(0)));
        let syntax = |byte: Option<u8>| byte.map(|byte| self.table_syntax(u32::from(byte)));
        scan::Passed { to: pos, last: syntax(last), before: syntax(before) }
    }
}
