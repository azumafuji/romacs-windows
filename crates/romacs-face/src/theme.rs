//! Themes as immutable values.
//!
//! A [`Theme`] is the fully materialised face table for one set of inputs:
//! the `defface` registry, one theme spec, one explicit [`UserOverrides`]
//! value, any runtime `set-face-attribute` edits, background and frame base.
//! Building collapses specs, checks topology and premerges Lisp queries.
//! Redisplay replays the C merge iteratively on a cache miss; relative heights
//! must be applied stepwise, not pre-multiplied before an absolute base.
//! Nothing about a built theme can change: every "mutation" returns a new
//! theme with a new [`Generation`], so a generation can never describe stale
//! data. Switching themes is replacing one `Theme` (an `Arc`) with another.

use std::collections::VecDeque;
use std::collections::hash_map::Entry;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::attr::{Attribute, Attrs, Height, Slot, Value};
use crate::datum::{BoundedDatum, Datum};
use crate::spec::{Background, Collapsed, FaceDef, FaceError};

/// Identity of one immutable face table. Minted only when a [`Theme`] (or a
/// [`crate::Remap`]) is constructed; never reused, never bumped by hand.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, romacs_snapshot::Snapshot)]
pub struct Generation(NonZeroU64);

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

impl Generation {
    pub(crate) fn mint() -> Generation {
        let n = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        Generation(NonZeroU64::new(n).expect("generation counter wrapped"))
    }

    #[must_use]
    pub fn get(self) -> u64 {
        self.0.get()
    }
}

/// The `defface` registry: which faces exist and their collapsed specs.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub struct Deffaces {
    aliases: FxHashMap<Arc<str>, Arc<str>>,
    order: Vec<Arc<str>>,
    specs: FxHashMap<Arc<str>, Collapsed>,
}

impl Deffaces {
    /// Register a face-alias at the boundary, before the immutable theme is built.
    ///
    /// # Errors
    /// Returns [`FaceError::InheritanceCycle`] if the target leads back to the alias.
    pub fn alias(&mut self, alias: &str, target: &str) -> Result<(), FaceError> {
        let mut path = vec![alias.to_owned()];
        let mut next = target;
        while let Some(parent) = self.aliases.get(next) {
            if path.iter().any(|n| n == next) {
                path.push(next.into());
                return Err(FaceError::InheritanceCycle { cycle: path });
            }
            path.push(next.into());
            next = parent;
        }
        if next == alias {
            path.push(next.into());
            return Err(FaceError::InheritanceCycle { cycle: path });
        }
        self.aliases.insert(alias.into(), target.into());
        Ok(())
    }

    /// `defface` / `face-spec-set` with `face-defface-spec`: collapse SPEC and
    /// register it. Redefining keeps the face's position.
    ///
    /// # Errors
    /// Propagates [`Collapsed::collapse`] errors without changing the registry.
    pub fn defface(&mut self, name: &str, spec: &BoundedDatum) -> Result<(), FaceError> {
        let name = self.canonical_name(name);
        let collapsed = Collapsed::collapse(name, spec)?;
        let key: Arc<str> = name.into();
        if self.specs.insert(key.clone(), collapsed).is_none() {
            self.order.push(key);
        }
        Ok(())
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.order.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn canonical_name<'a>(&'a self, mut name: &'a str) -> &'a str {
        while let Some(target) = self.aliases.get(name) {
            name = target;
        }
        name
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Collapsed> {
        self.specs.get(self.canonical_name(name))
    }
}

/// One authored theme's face specs, collapsed. No Custom priority machinery.
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
pub struct ThemeSpec {
    name: Arc<str>,
    faces: FxHashMap<Arc<str>, Collapsed>,
}

impl ThemeSpec {
    #[must_use]
    pub fn new(name: &str) -> ThemeSpec {
        ThemeSpec {
            name: name.into(),
            faces: FxHashMap::default(),
        }
    }

    /// Replace the theme's display spec for `face`.
    ///
    /// # Errors
    /// Propagates [`Collapsed::collapse`] errors without replacing the old spec.
    pub fn set_face(&mut self, face: &str, spec: &BoundedDatum) -> Result<(), FaceError> {
        self.faces
            .insert(face.into(), Collapsed::collapse(face, spec)?);
        Ok(())
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// One explicit user preference value, not an enabled-theme priority stack.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub struct UserOverrides {
    faces: FxHashMap<Arc<str>, FaceDef>,
}

impl UserOverrides {
    /// Read explicit `((FACE . PLIST) ...)` preferences; no Custom forms.
    ///
    /// # Errors
    /// Rejects malformed lists, duplicate names, invalid attribute values
    /// and malformed `:inherit` lists.
    pub fn from_alist(alist: &BoundedDatum) -> Result<Self, FaceError> {
        let malformed = || FaceError::Spec {
            face: String::new(),
            reason: "override must be ((FACE . PLIST) ...)",
            spec: alist.to_lisp(),
        };
        let entries = alist.as_list().ok_or_else(malformed)?;
        let mut user = Self::default();
        for entry in entries {
            let items = entry.as_list().ok_or_else(malformed)?;
            let name = items
                .first()
                .and_then(Datum::as_symbol)
                .ok_or_else(malformed)?;
            if user.faces.contains_key(name) {
                return Err(malformed());
            }
            let def = FaceDef::from_plist_raw(name, &items[1..])?;
            user.faces.insert(name.into(), def);
        }
        Ok(user)
    }

    /// Replace the user's attributes for `face`.
    ///
    /// # Errors
    /// Rejects a non-list, invalid attribute values or malformed inheritance
    /// without changing the user's preferences.
    pub fn set_face(&mut self, face: &str, plist: &crate::BoundedDatum) -> Result<(), FaceError> {
        let items = plist.as_list().ok_or_else(|| FaceError::Spec {
            face: face.into(),
            reason: "override is not a plist",
            spec: plist.to_lisp(),
        })?;
        self.faces
            .insert(face.into(), FaceDef::from_plist_raw(face, items)?);
        Ok(())
    }
}

/// The frame's base attributes beneath the default face: fully specified and
/// absolute, so every realised face is too. The one exception is
/// `:distant-foreground`, which GNU's default face also leaves unspecified
/// (it is absent from `face-attribute-name-alist`).
#[derive(Clone, Debug, PartialEq, romacs_snapshot::Snapshot)]
pub struct Base(Attrs);

impl Base {
    pub fn attrs(&self) -> &Attrs {
        &self.0
    }

    /// Check the attributes supplied by the frame.
    ///
    /// # Errors
    /// Except for `:distant-foreground`, no slot may be unspecified, reset
    /// or set to a relative height.
    pub fn new(attrs: Attrs) -> Result<Base, FaceError> {
        for a in Attribute::ALL {
            if a == Attribute::DistantForeground {
                continue;
            }
            match attrs.get(a) {
                Slot::Set(Value::Height(Height::Relative(_))) | Slot::Unspecified | Slot::Reset => {
                    return Err(FaceError::Spec {
                        face: "default".into(),
                        reason: "frame base attribute is not absolute",
                        spec: a.keyword().into(),
                    });
                }
                Slot::Set(_) => {}
            }
        }
        Ok(Base(attrs))
    }
}

/// How far `face-attribute` should resolve: GNU's INHERIT argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inherit {
    /// `nil`: the face's own value.
    No,
    /// `t`: merged along `:inherit`.
    Yes,
    /// `default`: merged with the default face too; always absolute.
    Default,
}

#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
pub(crate) struct Face {
    pub(crate) def: Arc<FaceDef>,
    /// The face's own attributes merged along its inheritance, resolved once.
    pub(crate) inherited: Attrs,
}

#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
struct Inputs {
    deffaces: Arc<Deffaces>,
    spec: Option<Arc<ThemeSpec>>,
    overrides: Arc<FxHashMap<Arc<str>, Vec<Datum>>>,
    override_order: Arc<Vec<Arc<str>>>,
    user: Arc<UserOverrides>,
    background: Background,
    base: Arc<Base>,
}

#[derive(Debug, romacs_snapshot::Snapshot)]
struct ThemeInner {
    generation: Generation,
    inputs: Inputs,
    faces: FxHashMap<Arc<str>, Face>,
    default_realized: Attrs,
}

/// An immutable face table and C merge context. Cheap to clone and switch.
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
pub struct Theme(Arc<ThemeInner>);

impl Theme {
    /// Build a theme with no user overrides.
    ///
    /// # Errors
    /// Rejects duplicate theme entries after alias resolution or a cycle
    /// in the selected inheritance graph.
    pub fn build(
        deffaces: Arc<Deffaces>,
        spec: Option<Arc<ThemeSpec>>,
        background: Background,
        base: Base,
    ) -> Result<Theme, FaceError> {
        Self::build_with_overrides(deffaces, spec, Arc::default(), background, base)
    }

    fn from_inputs(mut inputs: Inputs) -> Result<Theme, FaceError> {
        if let Some(spec) = &inputs.spec {
            inputs.spec = Some(Arc::new(ThemeSpec {
                name: spec.name.clone(),
                faces: canonical_faces(&inputs.deffaces, &spec.faces)?,
            }));
        }
        inputs.user = Arc::new(UserOverrides {
            faces: canonical_faces(&inputs.deffaces, &inputs.user.faces)?,
        });
        let faces = resolve_faces(&inputs)?;
        let default_realized = match faces.get("default") {
            Some(d) => d.inherited.merge(&inputs.base.0),
            None => inputs.base.0.clone(),
        };
        let default_realized = resolve_reset(&default_realized, &inputs.base.0);
        let mut theme = Theme(Arc::new(ThemeInner {
            generation: Generation::mint(),
            inputs,
            faces,
            default_realized,
        }));
        let default = crate::remap::render_named(
            &theme,
            &crate::Remap::empty(),
            "default",
            theme.base_attrs(),
        );
        Arc::get_mut(&mut theme.0)
            .expect("unpublished theme")
            .default_realized = default;
        Ok(theme)
    }

    /// Compose the theme and explicit user preferences over the frame base.
    ///
    /// # Errors
    /// Rejects duplicate names within either layer after alias resolution
    /// or a cycle in the resulting inheritance graph.
    pub fn build_with_overrides(
        deffaces: Arc<Deffaces>,
        spec: Option<Arc<ThemeSpec>>,
        user: Arc<UserOverrides>,
        background: Background,
        base: Base,
    ) -> Result<Theme, FaceError> {
        Self::from_inputs(Inputs {
            deffaces,
            spec,
            user,
            overrides: Arc::default(),
            override_order: Arc::default(),
            background,
            base: Arc::new(base),
        })
    }

    pub fn generation(&self) -> Generation {
        self.0.generation
    }

    #[must_use]
    pub fn background(&self) -> Background {
        self.0.inputs.background
    }

    /// Resolve aliases once at the named-face boundary. Alias registration is acyclic.
    #[must_use]
    pub fn canonical_name<'a>(&'a self, face: &'a str) -> &'a str {
        self.0.inputs.deffaces.canonical_name(face)
    }

    #[must_use]
    pub fn contains(&self, face: &str) -> bool {
        self.0.faces.contains_key(self.canonical_name(face))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.faces.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.faces.is_empty()
    }

    /// The face's own definition after spec selection and overrides.
    #[must_use]
    pub fn definition(&self, face: &str) -> Option<&FaceDef> {
        self.0.faces.get(self.canonical_name(face)).map(|f| &*f.def)
    }

    pub(crate) fn base_attrs(&self) -> &Attrs {
        &self.0.inputs.base.0
    }

    pub(crate) fn default_realized(&self) -> &Attrs {
        &self.0.default_realized
    }

    /// `face-attribute` without remapping (GNU's Lisp `face-attribute` does
    /// not consult `face-remapping-alist` either). `None` if FACE is unknown.
    #[must_use]
    pub fn face_attribute(&self, face: &str, attr: Attribute, inherit: Inherit) -> Option<Slot> {
        let f = self.0.faces.get(self.canonical_name(face))?;
        Some(match inherit {
            Inherit::No => f.def.attrs.get(attr).clone(),
            Inherit::Yes => f.inherited.get(attr).clone(),
            Inherit::Default => realize_over(&f.inherited, &self.0.default_realized)
                .get(attr)
                .clone(),
        })
    }

    /// The face's attributes made absolute over the default face and base.
    #[must_use]
    pub fn realize(&self, face: &str) -> Option<Attrs> {
        let face = self.canonical_name(face);
        self.0.faces.get(face)?;
        if face == "default" {
            return Some(self.0.default_realized.clone());
        }
        Some(crate::remap::render_named(
            self,
            &crate::Remap::empty(),
            face,
            &self.0.default_realized,
        ))
    }

    /// `set-face-attribute FACE nil ATTR VALUE`: a new theme with the change.
    ///
    /// # Errors
    /// Rejects an invalid attribute value or an `:inherit` that is malformed
    /// or would close a cycle.
    pub fn with_face_attribute(
        &self,
        face: &str,
        keyword: &str,
        value: &BoundedDatum,
    ) -> Result<Theme, FaceError> {
        self.with_face_attributes([(face, keyword, value)])
    }

    /// [`Theme::with_face_attribute`] for each of EDITS in order, built once:
    /// the theme the edits make one at a time when every one succeeds.
    ///
    /// # Errors
    /// Rejects invalid values and inheritance cycles in the final set of
    /// edits. Superseded values of the same keyword are discarded first.
    pub fn with_face_attributes<'e>(
        &self,
        edits: impl IntoIterator<Item = (&'e str, &'e str, &'e BoundedDatum)>,
    ) -> Result<Theme, FaceError> {
        let mut inputs = self.0.inputs.clone();
        let overrides = Arc::make_mut(&mut inputs.overrides);
        let order = Arc::make_mut(&mut inputs.override_order);
        for (face, keyword, value) in edits {
            let key: Arc<str> = self.canonical_name(face).into();
            let entry = overrides.entry(key).or_insert_with_key(|name| {
                order.push(name.clone());
                Vec::new()
            });
            // A keyword's later value wins over its earlier one whatever lies
            // between (`:bold' and `:weight' set one slot in order), so the
            // earlier pair goes: a face's edits stay one pair per keyword
            // however many times a theme sets them.
            if let Some(i) = entry
                .chunks_exact(2)
                .position(|pair| pair[0].as_symbol() == Some(keyword))
            {
                entry.drain(2 * i..2 * i + 2);
            }
            entry.push(Datum::symbol(keyword));
            entry.push((**value).clone());
        }
        Theme::from_inputs(inputs)
    }

    /// `defface` after the theme was built (a package loaded): a new theme.
    ///
    /// # Errors
    /// Reports invalid specs and cycles introduced by the new definition.
    pub fn with_defface(&self, face: &str, spec: &BoundedDatum) -> Result<Theme, FaceError> {
        let mut inputs = self.0.inputs.clone();
        Arc::make_mut(&mut inputs.deffaces).defface(face, spec)?;
        Theme::from_inputs(inputs)
    }

    /// Compose another theme spec with the same explicit user preferences.
    /// Transient runtime attribute edits are discarded; the user value stays.
    ///
    /// # Errors
    /// Rejects alias collisions in the new spec or cycles in the selected
    /// definitions for `background`.
    pub fn with_theme_spec(
        &self,
        spec: Option<Arc<ThemeSpec>>,
        background: Background,
    ) -> Result<Theme, FaceError> {
        let mut inputs = self.0.inputs.clone();
        inputs.spec = spec;
        inputs.background = background;
        inputs.overrides = Arc::default();
        inputs.override_order = Arc::default();
        Theme::from_inputs(inputs)
    }
}

/// Merge a face's inherited attributes over the realised default face.
pub(crate) fn realize_over(inherited: &Attrs, default_realized: &Attrs) -> Attrs {
    resolve_reset(&inherited.merge(default_realized), default_realized)
}

/// `reset` means "the default face's value" (xfaces.c `merge_named_face`).
pub(crate) fn resolve_reset(attrs: &Attrs, default_realized: &Attrs) -> Attrs {
    let mut out = attrs.clone();
    for a in Attribute::ALL {
        if matches!(attrs.get(a), Slot::Reset) {
            out.set(a, default_realized.get(a).clone());
        }
    }
    out
}

type Definitions = FxHashMap<Arc<str>, Arc<FaceDef>>;

fn resolve_faces(inputs: &Inputs) -> Result<FxHashMap<Arc<str>, Face>, FaceError> {
    let mut users: Vec<_> = inputs.user.faces.keys().collect();
    users.sort_unstable();
    let mut order = Vec::new();
    let mut defs = Definitions::default();
    let names = inputs
        .deffaces
        .order
        .iter()
        .chain(users)
        .chain(inputs.override_order.iter());
    for name in names {
        if let Entry::Vacant(slot) = defs.entry(name.clone()) {
            slot.insert(select(inputs, name)?);
            order.push(name.clone());
        }
    }
    let mut faces: FxHashMap<Arc<str>, Face> = FxHashMap::default();
    for name in topological(&order, &defs)? {
        let def = defs[name].clone();
        let mut inherited = def.attrs.clone();
        for parent in def.parents() {
            if let Some(p) = faces.get(parent) {
                inherited = inherited.merge(&p.inherited);
            }
        }
        faces.insert(name.clone(), Face { def, inherited });
    }
    Ok(faces)
}

/// `face-spec-recalc` for one face: the theme spec if it matches this
/// background, else the defface spec; a theme spec that leaves `:extend`
/// unspecified inherits the defface's; then `set-face-attribute` overrides.
fn select(inputs: &Inputs, name: &Arc<str>) -> Result<Arc<FaceDef>, FaceError> {
    let mode = inputs.background;
    let defface = inputs.deffaces.specs.get(name).and_then(|c| c.get(mode));
    let themed = inputs
        .spec
        .as_ref()
        .and_then(|s| s.faces.get(name))
        .and_then(|c| c.get(mode));
    let mut def = themed
        .or(defface)
        .map_or_else(FaceDef::default, |d| (**d).clone());
    if let (Some(_), Some(d)) = (themed, defface)
        && matches!(def.attrs.get(Attribute::Extend), Slot::Unspecified)
        && d.extend_mentioned
    {
        def.attrs
            .set(Attribute::Extend, d.attrs.get(Attribute::Extend).clone());
    }
    if name.as_ref() == "default" {
        def.reset_default();
    }
    if let Some(user) = inputs.user.faces.get(name) {
        def.attrs = user.attrs.merge(&def.attrs);
        if user.inherit.is_some() {
            def.inherit.clone_from(&user.inherit);
        }
    }
    if let Some(plist) = inputs.overrides.get(name) {
        def.apply_plist(name, plist)?;
    }
    if let Some(parents) = &mut def.inherit {
        for parent in parents {
            while let Some(target) = inputs.deffaces.aliases.get(parent) {
                parent.clone_from(target);
            }
        }
    }
    Ok(Arc::new(def))
}

fn canonical_faces<T: Clone>(
    registry: &Deffaces,
    faces: &FxHashMap<Arc<str>, T>,
) -> Result<FxHashMap<Arc<str>, T>, FaceError> {
    let mut canonical = FxHashMap::default();
    let mut names: Vec<&Arc<str>> = faces.keys().collect();
    names.sort();
    for name in names {
        let target: Arc<str> = registry.canonical_name(name).into();
        if canonical.insert(target, faces[name].clone()).is_some() {
            return Err(FaceError::Spec {
                face: name.to_string(),
                reason: "duplicate face after alias resolution",
                spec: name.to_string(),
            });
        }
    }
    Ok(canonical)
}

/// Kahn's algorithm over the `:inherit` graph. Undefined parents do not
/// block a face and repeated edges to one parent count only once.
fn topological<'a>(
    order: &'a [Arc<str>],
    defs: &'a Definitions,
) -> Result<Vec<&'a Arc<str>>, FaceError> {
    let mut pending = FxHashMap::default();
    let mut children: FxHashMap<&Arc<str>, Vec<&Arc<str>>> = FxHashMap::default();
    let mut queue = VecDeque::new();
    for name in order {
        let mut seen = FxHashSet::default();
        for parent in defs[name].parents() {
            if defs.contains_key(parent) && seen.insert(parent) {
                children.entry(parent).or_default().push(name);
            }
        }
        pending.insert(name, seen.len());
        if seen.is_empty() {
            queue.push_back(name);
        }
    }
    let mut topo = Vec::with_capacity(order.len());
    while let Some(name) = queue.pop_front() {
        for child in children.remove(name).unwrap_or_default() {
            let count = pending.get_mut(child).expect("every face has a count");
            *count -= 1;
            if *count == 0 {
                queue.push_back(child);
            }
        }
        topo.push(name);
    }
    if topo.len() == order.len() {
        Ok(topo)
    } else {
        Err(inheritance_cycle(order, defs, &pending))
    }
}

/// Follow unresolved parents from the first blocked face until one repeats.
fn inheritance_cycle(
    order: &[Arc<str>],
    defs: &Definitions,
    pending: &FxHashMap<&Arc<str>, usize>,
) -> FaceError {
    let blocked = |name: &&Arc<str>| pending.get(*name).is_some_and(|&count| count > 0);
    let mut here = order.iter().find(blocked).expect("a blocked face exists");
    let mut path = Vec::new();
    let mut positions = FxHashMap::default();
    loop {
        if let Some(i) = positions.insert(here, path.len()) {
            let cycle = path[i..]
                .iter()
                .copied()
                .chain([here])
                .map(ToString::to_string);
            return FaceError::InheritanceCycle {
                cycle: cycle.collect(),
            };
        }
        path.push(here);
        here = defs[here]
            .parents()
            .iter()
            .find(blocked)
            .expect("a blocked face has a blocked parent");
    }
}

/// The active theme: switching is replacing a value, O(1).
#[derive(Clone, Debug)]
pub struct ActiveTheme {
    current: Theme,
}

impl ActiveTheme {
    #[must_use]
    pub fn new(theme: Theme) -> ActiveTheme {
        ActiveTheme { current: theme }
    }

    #[must_use]
    pub fn get(&self) -> &Theme {
        &self.current
    }

    /// Install NEXT and return the previous theme.
    pub fn switch(&mut self, next: Theme) -> Theme {
        std::mem::replace(&mut self.current, next)
    }
}
