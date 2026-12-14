//! `face-remapping-alist` as an immutable value, bound to a theme.
//!
//! GNU applies remapping inside its recursive merge, cutting loops with a
//! linked list of "named merge points" on the C stack. Here a remapping is
//! a value with its own [`Generation`]; binding to a [`Theme`] produces an
//! immutable [`View`]. C merge points are replayed iteratively, preserving
//! transitive remapping barriers. [`crate::FaceCache`] memoizes each realized
//! face. Cycles between distinct remapping entries are rejected at binding;
//! inheritance backreferences use GNU's normal/remap hiding rules.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::attr::{Attribute, Attrs, validate_raw as validate};
use crate::datum::{BoundedDatum, Datum};
use crate::spec::{FaceDef, FaceError};
use crate::theme::{Base, Generation, Theme, resolve_reset};

/// One face reference, as `merge_face_ref` (xfaces.c) accepts them.
#[derive(Clone, Debug, PartialEq, romacs_snapshot::Snapshot)]
pub(crate) enum Layer {
    Named(Arc<str>),
    Anonymous(Arc<AnonymousFace>),
    /// `(:filtered (:window PARAMETER VALUE) REF)`.
    Filtered {
        parameter: Arc<str>,
        value: Datum,
        layers: Vec<Layer>,
    },
}

/// An anonymous face: an attribute plist, possibly inheriting.
#[derive(Clone, Debug, PartialEq, romacs_snapshot::Snapshot)]
pub(crate) struct AnonymousFace {
    pub attrs: Attrs,
    pub inherit: Vec<Layer>,
}

/// Checked face reference, with the highest precedence layer first.
#[must_use]
#[derive(Clone, Debug)]
pub struct FaceRef(Vec<Layer>);

impl FaceRef {
    /// Every face it names.
    #[must_use]
    pub fn names(&self) -> Vec<Arc<str>> {
        let mut named = Vec::new();
        layer_names(&self.0, &mut named);
        named.into_iter().cloned().collect()
    }
}

/// Parse a face reference. Nesting cannot exceed [`crate::datum::MAX_DEPTH`].
///
/// # Errors
/// Returns [`FaceError::Spec`] for a malformed reference, including invalid
/// filters and inherited references. Invalid anonymous attributes are skipped.
pub fn parse_face_ref(face_ref: &BoundedDatum) -> Result<FaceRef, FaceError> {
    parse_face_ref_raw(face_ref).map(FaceRef)
}

fn parse_face_ref_raw(face_ref: &Datum) -> Result<Vec<Layer>, FaceError> {
    let mut out = Vec::new();
    push_face_ref(face_ref, &mut out)?;
    Ok(out)
}

fn push_face_ref(r: &Datum, out: &mut Vec<Layer>) -> Result<(), FaceError> {
    match r {
        Datum::Nil => {}
        Datum::Symbol(s) | Datum::Str(s) => out.push(Layer::Named(s.clone())),
        Datum::T => out.push(Layer::Named("t".into())),
        Datum::Dotted(items, tail) if items.len() == 1 => {
            // (foreground-color . "red") / (background-color . "red")
            let attr = match items[0].as_symbol() {
                Some("foreground-color") => Attribute::Foreground,
                Some("background-color") => Attribute::Background,
                _ => return Err(bad_ref(r)),
            };
            let slot = validate("", attr, tail).map_err(|_| bad_ref(r))?;
            let mut attrs = Attrs::default();
            attrs.set(attr, slot);
            out.push(Layer::Anonymous(Arc::new(AnonymousFace {
                attrs,
                inherit: Vec::new(),
            })));
        }
        Datum::List(items) if items.first().and_then(Datum::as_symbol) == Some(":filtered") => {
            let [_, Datum::List(filter), inner] = items.as_slice() else {
                return Err(bad_ref(r));
            };
            let [kw, Datum::Symbol(parameter), value] = filter.as_slice() else {
                return Err(bad_ref(r));
            };
            if kw.as_symbol() != Some(":window") {
                return Err(bad_ref(r));
            }
            out.push(Layer::Filtered {
                parameter: parameter.clone(),
                value: value.clone(),
                layers: parse_face_ref_raw(inner)?,
            });
        }
        Datum::List(items) if items.first().is_some_and(Datum::is_keyword) => {
            out.push(Layer::Anonymous(Arc::new(parse_anonymous(items)?)));
        }
        Datum::List(items) => {
            for item in items {
                push_face_ref(item, out)?;
            }
        }
        _ => return Err(bad_ref(r)),
    }
    Ok(())
}

/// An anonymous plist. Unlike GNU, where an attribute *before* `:inherit` in
/// the plist is overridden by the inherited face, the plist's own attributes
/// always win over what it inherits, wherever `:inherit` appears; see
/// ledger/divergences. Invalid attributes are skipped, as GNU's merge skips
/// them (it logs and carries on).
fn parse_anonymous(plist: &[Datum]) -> Result<AnonymousFace, FaceError> {
    let mut attrs = Attrs::default();
    let mut inherit = Vec::new();
    for kv in plist.chunks(2) {
        let value = kv.get(1).unwrap_or(&Datum::Nil);
        match kv[0].as_symbol() {
            Some(":inherit") => inherit = parse_face_ref_raw(value)?,
            Some(k) => {
                if let Some(a) = Attribute::from_keyword(k)
                    && let Ok(slot) = validate("", a, value)
                {
                    attrs.set(a, slot);
                }
            }
            None => {}
        }
    }
    Ok(AnonymousFace { attrs, inherit })
}

fn bad_ref(r: &Datum) -> FaceError {
    FaceError::Spec {
        face: String::new(),
        reason: "invalid face reference",
        spec: r.to_lisp(),
    }
}

/// Where a merge reads faces: a [`Theme`], or a host's own live registry
/// through a [`LiveView`].
pub trait FaceSource {
    fn canonical<'a>(&'a self, face: &'a str) -> &'a str;
    fn def(&self, face: &str) -> Option<&FaceDef>;
    fn realized_default(&self) -> &Attrs;
}

impl FaceSource for Theme {
    fn canonical<'a>(&'a self, face: &'a str) -> &'a str {
        self.canonical_name(face)
    }
    fn def(&self, face: &str) -> Option<&FaceDef> {
        self.definition(face)
    }
    fn realized_default(&self) -> &Attrs {
        self.default_realized()
    }
}

/// An immutable `face-remapping-alist`.
#[derive(Debug, romacs_snapshot::Snapshot)]
pub struct Remap {
    generation: Generation,
    entries: FxHashMap<Arc<str>, Vec<Layer>>,
    order: Vec<Arc<str>>,
}

impl Remap {
    #[must_use]
    pub fn empty() -> Arc<Remap> {
        Arc::new(Remap {
            generation: Generation::mint(),
            entries: FxHashMap::default(),
            order: Vec::new(),
        })
    }

    /// Parse `((FACE . FACE-REF) ...)`. As with `assq`, the first entry for
    /// a face wins.
    ///
    /// # Errors
    /// Returns [`FaceError::Spec`] for a malformed alist, a non-symbol key
    /// or an invalid face reference, even in a later duplicate entry.
    pub fn from_alist(alist: &BoundedDatum) -> Result<Arc<Remap>, FaceError> {
        let items = alist.as_list().ok_or_else(|| bad_ref(alist))?;
        let mut entries: FxHashMap<Arc<str>, Vec<Layer>> = FxHashMap::default();
        let mut order = Vec::new();
        for item in items {
            let (face, rest) = match item {
                Datum::List(v) if !v.is_empty() => (v[0].as_symbol(), Datum::list(v[1..].to_vec())),
                Datum::Dotted(v, tail) if v.len() == 1 => (v[0].as_symbol(), (**tail).clone()),
                _ => return Err(bad_ref(item)),
            };
            let face: Arc<str> = face.ok_or_else(|| bad_ref(item))?.into();
            let layers = parse_face_ref_raw(&rest)?;
            entries.entry(face).or_insert_with_key(|name| {
                order.push(name.clone());
                layers
            });
        }
        Ok(Arc::new(Remap {
            generation: Generation::mint(),
            entries,
            order,
        }))
    }

    fn normalized(&self, source: &impl FaceSource) -> Result<Arc<Self>, FaceError> {
        let mut entries = FxHashMap::default();
        for name in &self.order {
            entries
                .entry(Arc::from(source.canonical(name)))
                .or_insert_with(|| self.entries[name].clone());
        }
        let normalized = Remap {
            generation: self.generation,
            entries,
            order: self.order.clone(),
        };
        check_remap_cycles(source, &normalized)?;
        Ok(Arc::new(normalized))
    }

    pub fn generation(&self) -> Generation {
        self.generation
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every face it remaps or names, for a host to define before binding.
    #[must_use]
    pub fn names(&self) -> Vec<Arc<str>> {
        let mut out: Vec<Arc<str>> = self.order.clone();
        for layers in self.entries.values() {
            let mut named = Vec::new();
            layer_names(layers, &mut named);
            out.extend(named.into_iter().cloned());
        }
        out
    }

    /// The window parameters its `:filtered` layers test, sorted, once each.
    #[must_use]
    pub fn filter_parameters(&self) -> Vec<Arc<str>> {
        let mut names = Vec::new();
        for layers in self.entries.values() {
            filter_names(layers, &mut names);
        }
        names.sort_unstable();
        names.dedup();
        names
    }

    /// This remapping as a window shows it (xfaces.c `filter_face_ref` and
    /// `evaluate_face_filter`): each `(:filtered (:window PARAMETER VALUE) REF)`
    /// is REF where MATCHES says the window's PARAMETER is VALUE, else nothing.
    pub fn for_window(&self, matches: &dyn Fn(&str, &Datum) -> bool) -> Arc<Remap> {
        Arc::new(Remap {
            generation: Generation::mint(),
            entries: self
                .entries
                .iter()
                .map(|(face, layers)| (face.clone(), for_window(layers, matches)))
                .collect(),
            order: self.order.clone(),
        })
    }
}

impl FaceRef {
    /// This reference as a window shows it, as [`Remap::for_window`].
    pub fn for_window(&self, matches: &dyn Fn(&str, &Datum) -> bool) -> FaceRef {
        FaceRef(for_window(&self.0, matches))
    }
}

fn filter_names(layers: &[Layer], out: &mut Vec<Arc<str>>) {
    for layer in layers {
        match layer {
            Layer::Named(_) => {}
            Layer::Anonymous(face) => filter_names(&face.inherit, out),
            Layer::Filtered {
                parameter, layers, ..
            } => {
                out.push(parameter.clone());
                filter_names(layers, out);
            }
        }
    }
}

fn for_window(layers: &[Layer], matches: &dyn Fn(&str, &Datum) -> bool) -> Vec<Layer> {
    let mut out = Vec::with_capacity(layers.len());
    for layer in layers {
        match layer {
            Layer::Named(_) => out.push(layer.clone()),
            Layer::Anonymous(face) => out.push(Layer::Anonymous(Arc::new(AnonymousFace {
                attrs: face.attrs.clone(),
                inherit: for_window(&face.inherit, matches),
            }))),
            Layer::Filtered {
                parameter,
                value,
                layers,
            } => {
                if matches(parameter, value) {
                    out.extend(for_window(layers, matches));
                }
            }
        }
    }
    out
}

/// A theme and a buffer-local remapping, resolved as immutable values.
#[derive(Debug, romacs_snapshot::Snapshot)]
pub struct View {
    theme: Theme,
    remap: Arc<Remap>,
    resolved: Arc<Remap>,
    default_realized: Attrs,
}

impl View {
    /// Bind the remapping to this theme's canonical face names.
    ///
    /// # Errors
    /// Returns [`FaceError::InheritanceCycle`] for cycles between distinct
    /// entries. A face may refer to its original definition.
    pub fn bind(theme: &Theme, remap: &Arc<Remap>) -> Result<View, FaceError> {
        Ok(Self::from_resolved(theme, remap, remap.normalized(theme)?))
    }

    fn from_resolved(theme: &Theme, remap: &Arc<Remap>, resolved: Arc<Remap>) -> Self {
        let default_realized = render_named(theme, &resolved, "default", theme.base_attrs());
        Self {
            theme: theme.clone(),
            remap: remap.clone(),
            resolved,
            default_realized,
        }
    }

    /// Keep a buffer paintable if binding fails. Return the unremapped view
    /// and the diagnostic for the caller to report.
    #[must_use]
    pub fn bind_or_unremapped(theme: &Theme, remap: &Arc<Remap>) -> (View, Option<FaceError>) {
        match Self::bind(theme, remap) {
            Ok(view) => (view, None),
            Err(error) => {
                let empty = Remap::empty();
                (
                    Self::from_resolved(theme, &empty, empty.clone()),
                    Some(error),
                )
            }
        }
    }

    #[must_use]
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    #[must_use]
    pub fn remap(&self) -> &Arc<Remap> {
        &self.remap
    }

    /// GNU's C `face-attributes-as-vector`, starting from unspecified slots.
    #[must_use]
    pub fn effective(&self, face: &str) -> Option<Attrs> {
        let name = self.theme.canonical_name(face);
        if !self.theme.contains(name) && !self.resolved.entries.contains_key(name) {
            return None;
        }
        Some(render_named(
            &self.theme,
            &self.resolved,
            name,
            &Attrs::default(),
        ))
    }

    pub fn effective_ref(&self, face_ref: &FaceRef) -> Attrs {
        render(
            &self.theme,
            &self.resolved,
            Task::Layers(&face_ref.0),
            &Attrs::default(),
        )
    }

    /// A text-property face reference made absolute by the C merge.
    pub fn realize_ref(&self, face_ref: &FaceRef) -> Attrs {
        render(
            &self.theme,
            &self.resolved,
            Task::Layers(&face_ref.0),
            &self.default_realized,
        )
    }

    /// Replay the C merge over the absolute default, truncating each step.
    #[must_use]
    pub fn realize(&self, face: &str) -> Option<Attrs> {
        let name = self.theme.canonical_name(face);
        if !self.theme.contains(name) && !self.resolved.entries.contains_key(name) {
            return None;
        }
        if name == "default" {
            return Some(self.default_realized.clone());
        }
        Some(render_named(
            &self.theme,
            &self.resolved,
            name,
            &self.default_realized,
        ))
    }
}

/// A host's faces as a merge reads them: definitions filled in on demand,
/// as what is shown asks for them, so nothing here scales with the faces a
/// session has defined. GNU's realized faces work the same way: an lface
/// vector is read when a face is shown, and a change empties the cache.
#[derive(Debug, romacs_snapshot::Snapshot)]
pub struct LiveView {
    /// Each face asked for: its definition, or None for no such face.
    defs: FxHashMap<Arc<str>, Option<FaceDef>>,
    aliases: FxHashMap<Arc<str>, Arc<str>>,
    resolved: Arc<Remap>,
    base: Attrs,
    default_realized: Attrs,
}

impl FaceSource for LiveView {
    fn canonical<'a>(&'a self, mut face: &'a str) -> &'a str {
        let mut steps = 0;
        while let Some(target) = self.aliases.get(face) {
            face = target;
            steps += 1;
            if steps > 64 {
                break;
            }
        }
        face
    }
    fn def(&self, face: &str) -> Option<&FaceDef> {
        self.defs.get(face).and_then(Option::as_ref)
    }
    fn realized_default(&self) -> &Attrs {
        &self.default_realized
    }
}

impl LiveView {
    #[must_use]
    pub fn new(base: &Base) -> LiveView {
        LiveView {
            defs: FxHashMap::default(),
            aliases: FxHashMap::default(),
            resolved: Remap::empty(),
            base: base.attrs().clone(),
            default_realized: base.attrs().clone(),
        }
    }

    /// Whether NAME was asked for already, as a face or as none.
    #[must_use]
    pub fn known(&self, name: &str) -> bool {
        self.defs.contains_key(name) || self.aliases.contains_key(name)
    }

    pub fn define(&mut self, name: Arc<str>, def: Option<FaceDef>) {
        self.defs.insert(name, def);
    }

    pub fn alias(&mut self, name: Arc<str>, target: Arc<str>) {
        self.aliases.insert(name, target);
    }

    /// Whether NAME is a face here.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        let name = self.canonical(name);
        self.def(name).is_some() || self.resolved.entries.contains_key(name)
    }

    /// Make `default` and REMAP what the merge works from. `default` and
    /// every face REMAP names (`Remap::names`) must be defined first.
    ///
    /// # Errors
    /// A cycle between distinct remap entries leaves this view unchanged
    /// and returns [`FaceError::InheritanceCycle`].
    pub fn bind(&mut self, remap: &Arc<Remap>) -> Result<(), FaceError> {
        let normalized = remap.normalized(self)?;
        let own = render_named(self, &Remap::empty(), "default", &Attrs::default());
        self.default_realized = resolve_reset(&own.merge(&self.base), &self.base);
        self.default_realized = render_named(self, &normalized, "default", &self.base);
        self.resolved = normalized;
        Ok(())
    }

    /// Replay the C merge over the absolute default, truncating each step.
    pub fn realize(&self, face: &str) -> Attrs {
        let name = self.canonical(face);
        if name == "default" {
            return self.default_realized.clone();
        }
        render_named(self, &self.resolved, name, &self.default_realized)
    }

    /// The face as text in it shows over the face BASE: what it leaves
    /// unset is BASE's (xdisp.c `face_at_string_position`'s base face).
    pub fn realize_over(&self, face: &str, base: &str) -> Attrs {
        let name = self.canonical(face);
        // Whole unless a remapping replaces it, perhaps with less.
        if name == "default" && !self.resolved.entries.contains_key(name) {
            return self.default_realized.clone();
        }
        render_named(self, &self.resolved, name, &self.realize(base))
    }

    /// Whether the face sets nothing, itself or through what it inherits:
    /// text in it shows the face it is over.
    #[must_use]
    pub fn blank(&self, face: &str) -> bool {
        let name = self.canonical(face);
        name != "default" && render_named(self, &self.resolved, name, &Attrs::default()).is_empty()
    }

    pub fn effective_ref(&self, face_ref: &FaceRef) -> Attrs {
        render(
            self,
            &self.resolved,
            Task::Layers(&face_ref.0),
            &Attrs::default(),
        )
    }

    /// A text-property face reference made absolute by the C merge.
    pub fn realize_ref(&self, face_ref: &FaceRef) -> Attrs {
        render(
            self,
            &self.resolved,
            Task::Layers(&face_ref.0),
            &self.default_realized,
        )
    }
}

fn layer_names<'a>(layers: &'a [Layer], out: &mut Vec<&'a Arc<str>>) {
    let mut stack: Vec<&Layer> = layers.iter().collect();
    while let Some(layer) = stack.pop() {
        match layer {
            Layer::Named(n) => out.push(n),
            Layer::Anonymous(a) => stack.extend(a.inherit.iter()),
            Layer::Filtered { .. } => {}
        }
    }
}

fn check_remap_cycles<S: FaceSource>(theme: &S, remap: &Remap) -> Result<(), FaceError> {
    let mut done = FxHashSet::default();
    let mut open = FxHashSet::default();
    let mut roots: Vec<&str> = remap.entries.keys().map(|s| &**s).collect();
    roots.sort_unstable();
    for root in roots {
        let mut path = Vec::new();
        let mut work = vec![(root, false)];
        while let Some((name, expanded)) = work.pop() {
            if expanded {
                open.remove(name);
                path.pop();
                done.insert(name);
                continue;
            }
            if done.contains(name) {
                continue;
            }
            if !open.insert(name) {
                let i = path.iter().position(|n| *n == name).unwrap_or(0);
                let mut cycle: Vec<String> =
                    path[i..].iter().map(|n: &&str| n.to_string()).collect();
                cycle.push(name.into());
                return Err(FaceError::InheritanceCycle { cycle });
            }
            path.push(name);
            work.push((name, true));
            let mut names = Vec::new();
            layer_names(&remap.entries[name], &mut names);
            for dep in names {
                let dep = theme.canonical(dep);
                if dep != name && remap.entries.contains_key(dep) {
                    work.push((dep, false));
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PointKind {
    Normal,
    Remap,
}

enum Task<'a> {
    Named(&'a str),
    Layers(&'a [Layer]),
    Attrs(&'a Attrs),
    Pop(&'a str, Option<PointKind>),
    FinishRemap,
}

pub(crate) fn render_named<S: FaceSource>(
    theme: &S,
    remap: &Remap,
    face: &str,
    under: &Attrs,
) -> Attrs {
    render(theme, remap, Task::Named(face), under)
}

fn push_layers<'a>(layers: &'a [Layer], work: &mut Vec<Task<'a>>) {
    for layer in layers {
        match layer {
            Layer::Named(name) => work.push(Task::Named(name)),
            Layer::Anonymous(face) => {
                work.push(Task::Attrs(&face.attrs));
                work.push(Task::Layers(&face.inherit));
            }
            Layer::Filtered { .. } => {}
        }
    }
}

/// A remap hides the normal merge point for its face. Referencing that
/// face again uses the original definition until the merge unwinds.
fn render<'a, S: FaceSource>(
    theme: &'a S,
    remap: &'a Remap,
    first: Task<'a>,
    under: &Attrs,
) -> Attrs {
    let mut value = under.clone();
    let mut latest = FxHashMap::default();
    let mut saved_values = Vec::new();
    let mut work = vec![first];
    while let Some(task) = work.pop() {
        match task {
            Task::Named(name) => {
                let name = theme.canonical(name);
                let last = latest.get(name).copied();
                if last == Some(PointKind::Normal) {
                    continue;
                }
                work.push(Task::Pop(name, last));
                if last.is_none()
                    && let Some(layers) = remap.entries.get(name)
                {
                    latest.insert(name, PointKind::Remap);
                    saved_values.push(std::mem::take(&mut value));
                    work.push(Task::FinishRemap);
                    work.push(Task::Layers(layers));
                } else {
                    latest.insert(name, PointKind::Normal);
                    if let Some(def) = theme.def(name) {
                        work.push(Task::Attrs(def.attrs()));
                        work.extend(def.parents().iter().map(|parent| Task::Named(parent)));
                    }
                }
            }
            Task::Layers(layers) => push_layers(layers, &mut work),
            Task::Attrs(attrs) => {
                value = resolve_reset(attrs, theme.realized_default()).merge(&value);
            }
            Task::Pop(name, Some(previous)) => {
                latest.insert(name, previous);
            }
            Task::Pop(name, None) => {
                latest.remove(name);
            }
            Task::FinishRemap => {
                value = value.merge(&saved_values.pop().expect("balanced remap values"));
            }
        }
    }
    value
}
