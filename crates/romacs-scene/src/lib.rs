//! The retained scene graph the host draws placements of.
//!
//! A scene is a tree of nodes changed by transactional diffs ([`diff`],
//! [`scene`]). The host lays a placement out with taffy ([`layout`]),
//! samples property motion on the scene's document clock ([`motion`]), and
//! lowers it to the renderer's [`draw::DrawList`] ([`lower`]) through the
//! composition walk ([`walk`]) in dependency order ([`graph`]).
//!
//! No GPU code lives here: the renderer consumes `draw`, and fonts and
//! images plug in through [`layout::Measure`] and [`lower::Resolve`].

pub mod diff;
pub mod draw;
pub mod graph;
pub mod layout;
pub mod lower;
pub mod motion;
pub mod node;
pub mod prop;
pub mod scene;
pub mod walk;
