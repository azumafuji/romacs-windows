//! A face's font identity: what of a face picks the font its glyphs
//! rasterize in, hashed, and each face's, hashed once a frame.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use romacs_display_protocol::face::Face;
use romacs_display_protocol::types::FaceId;
use rustc_hash::FxHashMap;

#[must_use]
pub fn glyph_font_identity(face: Option<&Face>) -> u64 {
    let Some(face) = face else {
        return 0;
    };

    let mut hasher = DefaultHasher::new();
    face.font_family.hash(&mut hasher);
    face.font_weight.hash(&mut hasher);
    face.font_size.to_bits().hash(&mut hasher);
    face.attributes.bits().hash(&mut hasher);
    // Layout-resolved font identity: two faces with identical request
    // fields but different realized fonts must not share cached glyphs.
    face.default_resolved_font_id.hash(&mut hasher);
    hasher.finish()
}

/// What of a face its font identity is made of, the family apart.
type Request = (u16, u32, u32, Option<romacs_display_protocol::font::ResolvedFontId>);

fn request(face: &Face) -> Request {
    (face.font_weight, face.font_size.to_bits(), face.attributes.bits(), face.default_resolved_font_id)
}

/// One face's identity, and the fields it was hashed from.
#[derive(Debug)]
struct Kept {
    request: Request,
    family: Box<str>,
    identity: u64,
}

/// Each face's [`glyph_font_identity`], hashed at its first glyph rather
/// than at every one. Kept by face id and checked against the face's own
/// fields, so a face of another frame or a scene that reuses an id is
/// hashed anew: an identity is never another face's. And the glyphs'
/// identities made since they were last counted.
#[derive(Debug, Default)]
pub(super) struct FontIdentities {
    faces: RefCell<FxHashMap<FaceId, Kept>>,
    made: Cell<usize>,
}

impl FontIdentities {
    /// FACE's identity, hashed now unless it was for these very fields.
    pub(super) fn of(&self, face: Option<&Face>) -> u64 {
        let Some(face) = face else { return 0 };
        let mut faces = self.faces.borrow_mut();
        let asked = request(face);
        match faces.get(&face.id) {
            Some(kept) if kept.request == asked && *kept.family == *face.font_family => kept.identity,
            _ => {
                let identity = glyph_font_identity(Some(face));
                faces.insert(face.id, Kept { request: asked, family: face.font_family.as_str().into(), identity });
                identity
            }
        }
    }

    /// Forget every face, as the frame's other face tables are.
    pub(super) fn clear(&mut self) {
        self.faces.get_mut().clear();
    }

    /// Count a glyph's identity made.
    pub(super) fn count(&self) {
        self.made.set(self.made.get() + 1);
    }

    /// The identities made since the last take.
    pub(super) fn take(&self) -> usize {
        self.made.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_identity_is_never_another_face_s_of_the_same_id() {
        let kept = FontIdentities::default();
        let mut face = Face::new(FaceId::new(5));
        face.font_family = "Mono".to_string();
        assert_eq!(kept.of(Some(&face)), glyph_font_identity(Some(&face)));
        for change in [|f: &mut Face| f.font_family = "Sans".into(), |f: &mut Face| f.font_size += 1.0,
            |f: &mut Face| f.font_weight = 700, |f: &mut Face| f.default_resolved_font_id = Some(romacs_display_protocol::font::ResolvedFontId(3))] {
            let before = kept.of(Some(&face));
            change(&mut face);
            assert_eq!(kept.of(Some(&face)), glyph_font_identity(Some(&face)));
            assert_ne!(kept.of(Some(&face)), before);
        }
        assert_eq!(kept.of(None), 0);
    }
}
