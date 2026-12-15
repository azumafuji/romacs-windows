//! The four case tables a buffer starts with, in GNU's order.
use super::{CharTable, Result, Value};

#[derive(romacs_snapshot::Snapshot)]
pub(crate) struct StandardCaseTables {
    /// Installed downcase, upcase, canonical and equivalence tables.
    roots: [Value; 4],
    /// The startup tables keep their Unicode fallback through writes and
    /// standard table replacements. A copy has its own serial.
    native_serials: [u64; 4],
}

impl StandardCaseTables {
    pub(crate) const EMPTY: Self = Self { roots: [Value::NIL; 4], native_serials: [0; 4] };

    /// GNU `casetab.c:init_casetab_once`, before Lisp Unicode enrichment.
    pub(crate) fn startup(purpose: Value, mut allocate: impl FnMut(CharTable) -> Value) -> Result<Self> {
        let mut cases = Self::EMPTY;
        for (kind, root) in cases.roots.iter_mut().enumerate() {
            let mut table = CharTable::new(purpose);
            table.initialize(3, Value::NIL)?;
            for byte in 0u8..=127 {
                let mapped = match kind {
                    1 | 3 if byte.is_ascii_lowercase() => byte.to_ascii_uppercase(),
                    1 => byte,
                    _ => byte.to_ascii_lowercase(),
                };
                table.set(usize::from(byte), Value::expect_fixnum(mapped))?;
            }
            cases.native_serials[kind] = table.serial();
            *root = allocate(table);
        }
        Ok(cases)
    }

    pub(crate) fn is_native(&self, table: &CharTable, kind: usize) -> bool {
        self.native_serials[kind] == table.serial()
    }

    pub(crate) fn roots(&self) -> &[Value; 4] {
        &self.roots
    }

    pub(crate) fn replace(&mut self, roots: [Value; 4]) {
        self.roots = roots;
    }

    pub(crate) fn rewrite(&mut self, rewrite: &impl Fn(&mut Value)) {
        self.roots.iter_mut().for_each(rewrite);
    }
}
