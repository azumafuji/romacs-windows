//! Semantic palettes: named colours and mappings resolved once.
//!
//! The `rum` theme is built on modus, whose model is already
//! "generate a palette, override it semantically, apply it as a unit". A
//! palette entry is either a colour, `unspecified`, or the name of another
//! entry (a mapping such as `(comment fg-dim)`); the effective palette is
//! the override layer, then the user layer, then the core layer, first
//! entry winning (modus's `(append overrides user core)` read by
//! `alist-get`).
//!
//! modus resolves mappings by recursion each time a face is built
//! (`modus-themes--retrieve-palette-value`), so a mapping loop is unbounded
//! Lisp recursion. Here every entry is resolved once at construction,
//! iteratively, and a loop is rejected with its members named.

use std::collections::hash_map::Entry;
use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::datum::{BoundedDatum, Datum};
use crate::theme::Generation;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteValue {
    Color(Arc<str>),
    Unspecified,
    /// A mapping to another palette entry.
    Ref(Arc<str>),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PaletteError {
    #[error("palette mapping loop: {}", .0.join(" -> "))]
    Cycle(Vec<String>),
    #[error("malformed palette entry: {0}")]
    Malformed(String),
}

/// One layer: `((NAME VALUE) ...)`, as modus writes palettes.
///
/// # Errors
/// Returns [`PaletteError::Malformed`] unless the layer is a proper list
/// of lists beginning with a symbol. Missing values mean `unspecified`.
pub fn parse_layer(alist: &BoundedDatum) -> Result<Vec<(Arc<str>, PaletteValue)>, PaletteError> {
    let items = alist
        .as_list()
        .ok_or_else(|| PaletteError::Malformed(alist.to_lisp()))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Datum::List(pair) = item else {
            return Err(PaletteError::Malformed(item.to_lisp()));
        };
        let name = pair
            .first()
            .and_then(Datum::as_symbol)
            .ok_or_else(|| PaletteError::Malformed(item.to_lisp()))?;
        // `(car (alist-get name palette))`: a missing value reads as nil.
        let value = match pair.get(1) {
            Some(Datum::Str(s)) => PaletteValue::Color(s.clone()),
            Some(Datum::Symbol(s)) if &**s == "unspecified" => PaletteValue::Unspecified,
            Some(Datum::Symbol(s)) => PaletteValue::Ref(s.clone()),
            Some(Datum::T) => PaletteValue::Ref("t".into()),
            _ => PaletteValue::Unspecified,
        };
        out.push((name.into(), value));
    }
    Ok(out)
}

/// A resolved palette: every name maps to a colour or `unspecified`.
#[derive(Debug)]
pub struct Palette {
    generation: Generation,
    order: Vec<Arc<str>>,
    resolved: FxHashMap<Arc<str>, Option<Arc<str>>>,
}

impl Palette {
    /// Resolve layers in precedence order, with overrides first. Unknown
    /// references resolve to `unspecified`.
    ///
    /// # Errors
    /// Returns [`PaletteError::Cycle`] if the winning mappings form a loop.
    pub fn layered(layers: &[&[(Arc<str>, PaletteValue)]]) -> Result<Palette, PaletteError> {
        let mut effective = FxHashMap::default();
        let mut order = Vec::new();
        for &layer in layers {
            for (name, value) in layer {
                if let Entry::Vacant(slot) = effective.entry(name.as_ref()) {
                    slot.insert(value);
                    order.push(name.clone());
                }
            }
        }
        let mut resolved = FxHashMap::default();
        for name in &order {
            resolve(name, &effective, &mut resolved)?;
        }
        Ok(Palette {
            generation: Generation::mint(),
            order,
            resolved,
        })
    }

    pub fn generation(&self) -> Generation {
        self.generation
    }

    /// `Some(None)` for an entry that resolves to `unspecified`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Option<&str>> {
        self.resolved.get(name).map(Option::as_deref)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(|n| &**n)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.order.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}

/// Follow one chain and memoize its result for every entry on the path.
fn resolve(
    start: &Arc<str>,
    effective: &FxHashMap<&str, &PaletteValue>,
    resolved: &mut FxHashMap<Arc<str>, Option<Arc<str>>>,
) -> Result<(), PaletteError> {
    let mut here = start;
    let mut chain = Vec::new();
    let mut positions = FxHashMap::default();
    let color = loop {
        if let Some(done) = resolved.get(here) {
            break done.clone();
        }
        let Some(&entry) = effective.get(here.as_ref()) else {
            break None;
        };
        if let Some(i) = positions.insert(here, chain.len()) {
            let cycle = chain[i..]
                .iter()
                .copied()
                .chain([here])
                .map(ToString::to_string);
            return Err(PaletteError::Cycle(cycle.collect()));
        }
        chain.push(here);
        match entry {
            PaletteValue::Color(c) => break Some(c.clone()),
            PaletteValue::Unspecified => break None,
            PaletteValue::Ref(next) => here = next,
        }
    };
    for name in chain {
        resolved.insert(name.clone(), color.clone());
    }
    Ok(())
}
