//! Detection policy. Read the enabled systems and their priorities, run the
//! byte scans, then select coding systems and their line-ending variants.
use super::{CHUNK, Fault, Kind, Leaf, Out, Pass, R, Value, coding_emit};
use super::category::{
    CATEGORIES, CATEGORY_BIG5, CATEGORY_CHARSET, CATEGORY_EMACS_MULE, CATEGORY_ISO_7, CATEGORY_ISO_7_ELSE,
    CATEGORY_ISO_7_TIGHT, CATEGORY_ISO_8_1, CATEGORY_ISO_8_2, CATEGORY_ISO_8_ELSE, CATEGORY_RAW_TEXT,
    CATEGORY_SJIS, CATEGORY_SYSTEMS, CATEGORY_UNDECIDED, CATEGORY_UTF_16_AUTO, CATEGORY_UTF_16_BE,
    CATEGORY_UTF_16_BE_NOSIG, CATEGORY_UTF_16_LE, CATEGORY_UTF_16_LE_NOSIG, CATEGORY_UTF_8_AUTO,
    CATEGORY_UTF_8_NOSIG, CATEGORY_UTF_8_SIG, PRIORITIES,
};

mod iso;
mod scan;

use iso::detect_iso_2022;
use scan::{
    EOL_SEEN_LF, detect_big5, detect_emacs_mule, detect_eol, detect_head_ascii, detect_head_scan, detect_sjis,
    detect_utf_16, detect_utf_8, eol_index,
};

const MASK_UTF_8: u32 = 1 << CATEGORY_UTF_8_AUTO | 1 << CATEGORY_UTF_8_NOSIG | 1 << CATEGORY_UTF_8_SIG;
const MASK_UTF_16: u32 = 0b11111 << CATEGORY_UTF_16_AUTO;
const MASK_ISO_7BIT: u32 = 1 << CATEGORY_ISO_7 | 1 << CATEGORY_ISO_7_TIGHT;
const MASK_ISO_8BIT: u32 = 1 << CATEGORY_ISO_8_1 | 1 << CATEGORY_ISO_8_2;
const MASK_ISO_7_ELSE: u32 = 1 << CATEGORY_ISO_7_ELSE;
const MASK_ISO_8_ELSE: u32 = 1 << CATEGORY_ISO_8_ELSE;
const MASK_ISO: u32 = MASK_ISO_7BIT | MASK_ISO_8BIT | MASK_ISO_7_ELSE | MASK_ISO_8_ELSE;
const MASK_ISO_ESCAPE: u32 = MASK_ISO_7BIT | MASK_ISO_7_ELSE | MASK_ISO_8_ELSE;
/// coding.c `CATEGORY_MASK_ANY`: every detecting category, raw-text and
/// undecided excluded.
const MASK_ANY: u32 = (1 << CATEGORY_RAW_TEXT) - 1;

/// What `detect_coding_iso_2022` reads of the ISO categories' coding
/// systems and the charset registry.
struct IsoContext {
    /// Per ISO category (iso-7 .. iso-8-else): its system's safe-charsets
    /// (`coding_attr_safe_charsets`, 255 for unsafe) and ISO flags; None
    /// when the category has no system.
    systems: [Option<(Vec<u8>, i64)>; 6],
    /// `iso_charset_table`: (DIMENSION, CHARS-96, FINAL) to charset id.
    iso: Vec<((i64, bool, i64), usize)>,
    /// `Vlatin_extra_code_table`'s non-nil entries, when it is a vector.
    latin_extra: Option<Vec<bool>>,
    inhibit_ied: bool,
}

/// coding.c `coding_detection_info`.
#[derive(Default)]
struct DetectInfo { checked: u32, found: u32, rejected: u32 }

/// What `detect_scan` saw: the detectors' masks, whether a null byte or an
/// 8-bit byte occurred, the ASCII head, the EOL bits of the skip, and the
/// detecting categories in priority order with their systems.
struct DetectScan { info: DetectInfo, null_byte: bool, eight_bit: bool, head_ascii: usize, eol_seen: u8, order: Vec<(usize, Value)> }

impl DetectScan {
    fn plain_ascii(&self, len: usize) -> bool {
        !self.null_byte && !self.eight_bit && self.head_ascii >= len && self.info.found == 0
    }
}

impl Leaf<'_> {
    /// `decode_coding_gap`'s ASCII fast path (coding.c:7928-7970): for
    /// all-ASCII BYTES and an ASCII-compatible coding with undecided EOL,
    /// `check_ascii`'s EOL bits pick the subsidiary (an index into its EOL
    /// vector), which the string decoder does not do.
    pub(crate) fn coding_ascii_eol(&mut self, bytes: &[u8], attrs: Value) -> R<Option<usize>> {
        if !bytes.is_ascii() || self.vector_get(attrs, Value::expect_fixnum(5))? == Value::NIL
            || self.flag_variable("disable-ascii-optimization")? || self.flag_variable("inhibit-eol-conversion")? {
            return Ok(None);
        }
        let mut pass = Pass::new(crate::quit::NativeStop::never());
        Ok(super::coding_eol_bytes(bytes, &mut pass))
    }

    fn flag_variable(&mut self, name: &str) -> R<bool> {
        Ok(self.variable_or_nil(name)? != Value::NIL)
    }

    /// The null-byte and ISO escape overrides for both scan paths.
    pub(in crate::prim) fn coding_detection_inhibitors(&mut self, attrs: Value) -> R<(bool, bool)> {
        // inhibit_flag (encode_inhibit_flag (ATTR), VARIABLE).
        let mut inhibit = |index: i64, variable: &str| -> R<bool> {
            let flag = self.vector_get(attrs, Value::expect_fixnum(index))?;
            let encoded = if flag == Value::NIL { -1 } else { i32::from(flag == Value::TRUE) };
            Ok(0 < encoded + i32::from(self.flag_variable(variable)?))
        };
        Ok((inhibit(27, "inhibit-null-byte-detection")?, inhibit(28, "inhibit-iso-escape-detection")?))
    }

    pub(super) fn coding_detect_pass(&mut self, bytes: &[u8], attrs: Value, pass: &mut Pass) -> R<(Option<Value>, Option<usize>)> {
        let kind = self.vector_get(attrs, Value::expect_fixnum(3))?;
        let category = self.vector_get(attrs, Value::expect_fixnum(14))?.integer_value().unwrap_or(0) as usize;
        if kind != self.intern("undecided") {
            return self.detect_auto_bom(category, bytes, attrs, pass);
        }
        let (scan, chosen) = self.detect_scan(bytes, attrs, true, pass)?;
        if pass.stopped { return Ok((None, None)) }
        if scan.plain_ascii(bytes.len()) {
            return Ok((None, eol_index(scan.eol_seen)));
        }
        let DetectScan { info, null_byte, eol_seen, order, .. } = scan;
        let found = if let Some((category, system)) = chosen {
            if category == CATEGORY_UTF_8_AUTO || category == CATEGORY_UTF_16_AUTO {
                let attrs = self.coding_required(system)?;
                let attrs = self.vector_get(attrs, Value::expect_fixnum(0))?;
                let systems = self.vector_get(attrs, Value::expect_fixnum(24))?;
                match self.pair(systems) {
                    Some((sig, nosig)) if category == CATEGORY_UTF_8_AUTO => if info.found & 1 << CATEGORY_UTF_8_SIG != 0 { sig } else { nosig },
                    // coding.c: little-endian is the car, big-endian the cdr.
                    Some((le, be)) => if info.found & 1 << CATEGORY_UTF_16_LE != 0 { le }
                        else if info.found & 1 << CATEGORY_UTF_16_BE != 0 { be }
                        else { return Ok((None, eol_index(eol_seen))) },
                    None => system,
                }
            } else {
                system
            }
        } else if null_byte {
            self.intern("no-conversion")
        } else if info.rejected & MASK_ANY == MASK_ANY {
            self.intern("raw-text")
        } else if info.rejected != 0 {
            match order.iter().find(|(category, _)| info.rejected & 1 << category == 0) {
                Some(&(_, system)) => system,
                None => return Ok((None, eol_index(eol_seen))),
            }
        } else {
            return Ok((None, eol_index(eol_seen)));
        };
        Ok((Some(found), eol_index(eol_seen)))
    }

    fn detect_auto_bom(&mut self, category: usize, bytes: &[u8], attrs: Value, pass: &mut Pass) -> R<(Option<Value>, Option<usize>)> {
        if category == CATEGORY_UTF_8_AUTO {
            let systems = self.vector_get(attrs, Value::expect_fixnum(24))?;
            let Some((sig, nosig)) = self.pair(systems) else { return Ok((None, None)) };
            let head_ascii = detect_head_ascii(bytes, pass);
            if pass.stopped { return Ok((None, None)) }
            if head_ascii == bytes.len() { return Ok((Some(nosig), None)) }
            let mut info = DetectInfo::default();
            if !detect_utf_8(bytes, head_ascii, &mut info, pass) || pass.stopped { return Ok((None, None)) }
            return Ok((Some(if info.found & 1 << CATEGORY_UTF_8_SIG != 0 { sig } else { nosig }), None));
        }
        if category == CATEGORY_UTF_16_AUTO {
            let systems = self.vector_get(attrs, Value::expect_fixnum(24))?;
            let Some((le, be)) = self.pair(systems) else { return Ok((None, None)) };
            let mut info = DetectInfo::default();
            if !detect_utf_16(bytes, &mut info, pass) || pass.stopped { return Ok((None, None)) }
            return Ok((if info.found & 1 << CATEGORY_UTF_16_LE != 0 { Some(le) }
                else if info.found & 1 << CATEGORY_UTF_16_BE != 0 { Some(be) } else { None }, None));
        }
        Ok((None, None))
    }

    /// The scan `detect_coding` and `detect_coding_system` share for the
    /// undecided system ATTRS over BYTES: the skip over ASCII (ISO-2022's
    /// escapes detected there), then each category's detector in priority
    /// order. With HIGHEST the first complete category found ends it, and
    /// is returned.
    fn detect_scan(&mut self, bytes: &[u8], attrs: Value, highest: bool, pass: &mut Pass) -> R<(DetectScan, Option<(usize, Value)>)> {
        let (inhibit_nbd, inhibit_ied) = self.coding_detection_inhibitors(attrs)?;
        let prefer_utf_8 = self.vector_get(attrs, Value::expect_fixnum(29))? != Value::NIL;
        let scan_eol = !self.flag_variable("disable-ascii-optimization")? && !self.flag_variable("inhibit-eol-conversion")?;
        let systems = self.coding_category_state(CATEGORY_SYSTEMS)?;
        let priorities = self.coding_category_state(PRIORITIES)?;
        let mut order = Vec::with_capacity(CATEGORY_RAW_TEXT);
        for i in 0..CATEGORY_RAW_TEXT {
            let category = self.priority_category(priorities, i)?;
            order.push((category, self.vector_get(systems, Value::expect_fixnum(category))?));
        }
        // detect_coding_iso_2022 reads the global variable itself; the
        // system's attribute only gates the initial escape scan.
        let iso_inhibit = self.flag_variable("inhibit-iso-escape-detection")?;
        let iso = self.iso_context(systems, iso_inhibit)?;
        let mut info = DetectInfo::default();
        let (head_ascii, null_byte, eight_bit, eol_seen) =
            detect_head_scan(bytes, inhibit_nbd, inhibit_ied, scan_eol, &iso, &mut info, pass);
        let mut scan = DetectScan { info, null_byte, eight_bit, head_ascii, eol_seen, order };
        if pass.stopped || scan.plain_ascii(bytes.len()) { return Ok((scan, None)); }
        let chosen = self.detect_candidates(bytes, &iso, prefer_utf_8, highest, &mut scan, pass)?;
        Ok((scan, chosen))
    }

    fn detect_candidates(
        &mut self, bytes: &[u8], iso: &IsoContext, prefer_utf_8: bool, highest: bool,
        scan: &mut DetectScan, pass: &mut Pass,
    ) -> R<Option<(usize, Value)>> {
        let head_ascii = scan.head_ascii;
        let info = &mut scan.info;
        if head_ascii >= bytes.len() {
            // All bytes 7-bit: only an ISO-2022 category can have been found.
            return Ok(scan.order.iter().copied().find(|&(category, _)| info.found & 1 << category != 0));
        }
        if scan.null_byte {
            info.checked |= !MASK_UTF_16;
            info.rejected |= !MASK_UTF_16;
        } else if prefer_utf_8 && detect_utf_8(bytes, head_ascii, info, pass) {
            info.checked |= !MASK_UTF_8;
            info.rejected |= !MASK_UTF_8;
        }
        for &(category, system) in &scan.order {
            if pass.stopped { break }
            let bit = 1u32 << category;
            if system == Value::NIL {
                info.rejected |= bit;
                continue;
            } else if category >= CATEGORY_RAW_TEXT {
                continue;
            } else if info.checked & bit != 0 {
                if highest && info.found & bit != 0 { return Ok(Some((category, system))) }
                continue;
            }
            let complete = match category {
                CATEGORY_ISO_7..=CATEGORY_ISO_8_ELSE => detect_iso_2022(bytes, head_ascii, iso, info),
                CATEGORY_UTF_8_AUTO..=CATEGORY_UTF_8_SIG => detect_utf_8(bytes, head_ascii, info, pass),
                CATEGORY_UTF_16_AUTO..=CATEGORY_UTF_16_LE_NOSIG => detect_utf_16(bytes, info, pass),
                CATEGORY_CHARSET => self.detect_charset(system, bytes, head_ascii, info)?,
                CATEGORY_SJIS => {
                    let spec = self.coding_required(system)?;
                    let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
                    let charsets = self.coding_items(self.vector_get(attrs, Value::expect_fixnum(4))?)?.len();
                    detect_sjis(bytes, head_ascii, if charsets <= 3 { 0xEF } else { 0xFC }, info)
                }
                CATEGORY_BIG5 => detect_big5(bytes, head_ascii, info),
                CATEGORY_EMACS_MULE => detect_emacs_mule(bytes, head_ascii, &self.emacs_mule_bytes(), info),
                _ => return Err(Fault::Error(format!("VM2 coding detection of the {} category is unsupported", CATEGORIES[category]))),
            };
            if highest && complete && info.found & bit != 0 { return Ok(Some((category, system))) }
        }
        Ok(None)
    }

    /// coding.c `Fdetect_coding_string`.
    pub(crate) fn coding_detect_string(&mut self, string: Value, highest: Value) -> Out {
        let source = self.string_view(string)?;
        let bytes = if source.is_multibyte() {
            let mut bytes = Vec::with_capacity(source.bytes().len());
            for code in source.chars() {
                if code >= crate::lstring::BYTE8_OFFSET + 128 { bytes.push((code - crate::lstring::BYTE8_OFFSET) as u8); }
                else { coding_emit(code, &mut bytes); }
            }
            bytes
        } else { source.bytes().to_vec() };
        self.coding_detect_system(&bytes, highest != Value::NIL)
    }

    /// coding.c `detect_coding_system` for `undecided` over BYTES: the
    /// possible coding systems in priority order, each given the EOL type
    /// the text shows, or with HIGHEST the first of them (nil if none).
    pub(crate) fn coding_detect_system(&mut self, bytes: &[u8], highest: bool) -> Out {
        let undecided = self.intern("undecided");
        let spec = self.coding_required(undecided)?;
        let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
        let (scan, chosen) = self.detect_scan(bytes, attrs, highest, &mut Pass::new(crate::quit::NativeStop::never()))?;
        let DetectScan { mut info, null_byte, order, .. } = scan;
        let systems = self.coding_category_state(CATEGORY_SYSTEMS)?;
        let mut val: Vec<Value> = Vec::new();
        if info.rejected & MASK_ANY == MASK_ANY || null_byte {
            info.found = 1 << CATEGORY_RAW_TEXT;
            val.push(self.intern("no-conversion"));
        } else if info.rejected == 0 && info.found == 0 {
            info.found = MASK_ANY;
            val.push(self.vector_get(systems, Value::expect_fixnum(CATEGORY_UNDECIDED))?);
        } else if highest {
            if info.found != 0 {
                // GNU keeps the loop's category, utf-16-auto's mask the
                // byte order it found, and its system.
                let (mut category, system) = chosen.or_else(|| order.last().copied()).unwrap_or((CATEGORY_RAW_TEXT, Value::NIL));
                if category == CATEGORY_UTF_16_AUTO {
                    category = if info.found & 1 << CATEGORY_UTF_16_LE != 0 { CATEGORY_UTF_16_LE } else { CATEGORY_UTF_16_BE };
                }
                info.found = 1 << category;
                val.push(system);
            } else if let Some(&(category, system)) = order.iter().find(|(category, _)| info.rejected & 1 << category == 0) {
                info.found = 1 << category;
                val.push(system);
            }
        } else {
            let mask = info.rejected | info.found;
            let mut extra = 0;
            for &(category, system) in order.iter().rev() {
                if mask & 1 << category == 0 {
                    extra |= 1 << category;
                    if system != Value::NIL { val = vec![system]; }
                }
            }
            let found: Vec<Value> = order.iter().filter(|(category, _)| info.found & 1 << category != 0).map(|&(_, system)| system).collect();
            val.splice(0..0, found);
            info.found |= extra;
        }
        self.choose_coding_eol(bytes, &mut val, info.found, null_byte)?;
        Ok(if highest { val.first().copied().unwrap_or(Value::NIL) } else { self.list(&val) })
    }

    fn choose_coding_eol(&mut self, bytes: &[u8], val: &mut [Value], found: u32, null_byte: bool) -> R<()> {
        let normal = (found & !MASK_UTF_16 != 0).then(|| if null_byte { EOL_SEEN_LF } else { detect_eol(bytes, false) });
        let be = found & (1 << CATEGORY_UTF_16_BE | 1 << CATEGORY_UTF_16_BE_NOSIG) != 0;
        let le = found & (1 << CATEGORY_UTF_16_LE | 1 << CATEGORY_UTF_16_LE_NOSIG) != 0;
        let utf16 = (be || le).then(|| detect_eol(bytes, true));
        for name in val.iter_mut() {
            let spec = self.coding_required(*name)?;
            let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
            let eol = self.vector_get(spec, Value::expect_fixnum(2))?;
            if self.kind(eol) != Kind::Vector { continue }
            let category = self.vector_get(attrs, Value::expect_fixnum(14))?.integer_value().unwrap_or(0) as usize;
            let seen = match category {
                CATEGORY_UTF_16_BE | CATEGORY_UTF_16_BE_NOSIG => utf16.filter(|_| be),
                CATEGORY_UTF_16_LE | CATEGORY_UTF_16_LE_NOSIG => utf16.filter(|_| le),
                _ => normal,
            };
            if let Some(index) = seen.and_then(eol_index) {
                *name = self.vector_get(eol, Value::expect_fixnum(index))?;
            }
        }
        Ok(())
    }

    /// `detect_coding`'s choice for decoding BYTES with the system NAME
    /// (spec SPEC, attributes ATTRS): the system found, given NAME's own
    /// EOL type when NAME specifies one; None when NAME decodes itself.
    pub(crate) fn coding_detected_system(&mut self, spec: Value, attrs: Value, bytes: &[u8]) -> R<Option<Value>> {
        let mut pass = Pass::new(crate::quit::NativeStop::never());
        self.coding_detected_system_pass(spec, attrs, bytes, &mut pass)
    }

    pub(super) fn coding_detected_system_pass(&mut self, spec: Value, attrs: Value, bytes: &[u8], pass: &mut Pass) -> R<Option<Value>> {
        let (found, eol_seen) = self.coding_detect_pass(bytes, attrs, pass)?;
        if pass.stopped { return Ok(None); }
        let eols = self.vector_get(spec, Value::expect_fixnum(2))?;
        let Some(mut found) = found else {
            // Nothing detected (ASCII): an undecided system still takes
            // the EOL the scan saw (adjust_coding_eol_type), so ASCII text
            // decodes as undecided-unix, as GNU reports it.
            if self.vector_get(attrs, Value::expect_fixnum(3))? == self.intern("undecided") && self.kind(eols) == Kind::Vector
                && let Some(index) = eol_seen {
                return Ok(Some(self.vector_get(eols, Value::expect_fixnum(index))?));
            }
            return Ok(None);
        };
        if self.kind(eols) != Kind::Vector {
            let found_spec = self.coding_required(found)?;
            let found_eols = self.vector_get(found_spec, Value::expect_fixnum(2))?;
            if self.kind(found_eols) == Kind::Vector {
                let index = ["unix", "dos", "mac"].iter().position(|e| eols == self.intern(e)).unwrap_or(0);
                found = self.vector_get(found_eols, Value::expect_fixnum(index))?;
            }
        }
        Ok(Some(found))
    }

    /// The ISO categories' systems, as `detect_coding_iso_2022` sets them
    /// up (`setup_iso_safe_charsets` for a full-support system), and the
    /// registry's ISO charset table.
    fn iso_context(&mut self, systems: Value, inhibit_ied: bool) -> R<IsoContext> {
        let mut found: [Option<(Vec<u8>, i64)>; 6] = Default::default();
        for (category, slot) in found.iter_mut().enumerate() {
            let system = self.vector_get(systems, Value::expect_fixnum(category))?;
            if system == Value::NIL { continue }
            let spec = self.coding_required(system)?;
            let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
            let flags = self.vector_get(attrs, Value::expect_fixnum(23))?.integer_value().unwrap_or(0);
            let safe = self.iso_safe_charsets(attrs, flags)?;
            *slot = Some((safe, flags));
        }
        let latin = self.intern("latin-extra-code-table");
        let latin_extra = match self.variable_value(latin)?.filter(|&table| self.kind(table) == Kind::Vector) {
            Some(table) => Some((0..256).map(|i| self.vector_get(table, Value::expect_fixnum(i)).map(|v| v != Value::NIL)).collect::<std::result::Result<Vec<_>, _>>()?),
            None => None,
        };
        Ok(IsoContext { systems: found, iso: self.vm.charsets.iso.clone(), latin_extra, inhibit_ied })
    }

    /// coding.c `detect_coding_charset` over BYTES for SYSTEM, the system set
    /// up for the charset category: every code must start at a byte its
    /// charset-valids entry accepts and fit the code space of one of the
    /// entry's charsets; an 8-bit byte makes it found. For an `iso-8859-` or
    /// `iso-latin-` system a C1 byte also needs `latin-extra-code-table`.
    fn detect_charset(&mut self, system: Value, bytes: &[u8], head_ascii: usize, info: &mut DetectInfo) -> R<bool> {
        info.checked |= 1 << CATEGORY_CHARSET;
        let spec = self.coding_required(system)?;
        let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
        let valids = self.vector_get(attrs, Value::expect_fixnum(16))?;
        let name = self.symbol_name(system)?;
        let check_latin_extra = name.starts_with("iso-8859-") || name.starts_with("iso-latin-");
        let symbol = self.intern("latin-extra-code-table");
        let table = self.variable_value(symbol)?.filter(|&table| self.kind(table) == Kind::Vector);
        let mut at = if self.vector_get(attrs, Value::expect_fixnum(5))? != Value::NIL { head_ascii } else { 0 };
        let mut found = false;
        let accepted = 'codes: loop {
            let Some(&c) = bytes.get(at) else { break true };
            at += 1;
            let entry = self.vector_get(valids, Value::expect_fixnum(c))?;
            if entry == Value::NIL { break false }
            if c >= 0x80 {
                if c < 0xA0 && check_latin_extra {
                    let extra = match table { Some(table) => self.vector_get(table, Value::expect_fixnum(c))?, None => Value::NIL };
                    if extra == Value::NIL { break false }
                }
                found = true;
            }
            // A charset id, or a list of them, smallest dimension first.
            // IDX carries across the list: a later charset continues after
            // the bytes an earlier one consumed, as GNU's loop does.
            let ids = if entry.integer_value().is_some() { vec![entry] } else { self.coding_items(entry)? };
            let mut idx = 1;
            for id in ids {
                let record = self.charset_record_of(id.integer_value().unwrap() as usize);
                let (dim, space) = (record.dimension as usize, record.space);
                while idx < dim {
                    // too_short
                    let Some(&c) = bytes.get(at) else { break 'codes false };
                    at += 1;
                    let byte = (dim - 1 - idx) * 2;
                    if !(space[byte]..=space[byte + 1]).contains(&u32::from(c)) { break }
                    idx += 1;
                }
                if idx == dim { continue 'codes }
            }
            break false
        };
        let bit = 1 << CATEGORY_CHARSET;
        if !accepted { info.rejected |= bit; } else { info.found |= if found { bit } else { 0 }; }
        Ok(accepted)
    }
}
