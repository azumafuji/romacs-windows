//! Each top-level frame lays out under its own id: its placement names it,
//! its child frames name it as their parent, and a frame laid out after
//! another root, retained or anew, never carries the other root's id.
pub mod support;

use std::rc::Rc;

use romacs_display_protocol::{DisplayFrameId, FrameGlyphBuffer};
use romacs_layout_input::{ChildFrameSnapshot, FrameSnapshot, LineWrap, PlacedWindowSnapshot, WindowSnapshot};

fn placed(id: u64, text: &str) -> PlacedWindowSnapshot {
    let face = support::face("DejaVu Sans Mono", 16.0);
    let window = WindowSnapshot {
        id,
        wrap: LineWrap::Truncate,
        ..support::window(100, 60, support::slice(text), vec![face])
    };
    support::placed(0, 0, window)
}

fn child(id: u64, window: u64) -> ChildFrameSnapshot {
    ChildFrameSnapshot { id, x: 10, y: 5, width: 100, height: 60, border: 0, border_color: [0; 3], background: [20; 3], background_alpha: 1.0,
        windows: vec![placed(window, "child")], selection: None, radius: 0, glow: None, shadow: false, outline: None, cursor_color: None }
}

/// Top-level frame ID showing window WINDOW, with CHILDREN over it.
fn root(id: u64, window: u64, children: Vec<ChildFrameSnapshot>) -> Rc<FrameSnapshot> {
    Rc::new(FrameSnapshot {
        id,
        children,
        ..support::frame(200, 100, vec![placed(window, "root text")])
    })
}

/// FRAME is top-level frame ROOT's presentation PRESENTATION.
fn assert_root(frame: &FrameGlyphBuffer, root: u64, presentation: u64) {
    let placement = frame.frame_placement;
    assert_eq!((placement.frame(), placement.parent()), (DisplayFrameId::new(root), None));
    assert_eq!((placement.presentation().get(), frame.presentation_id.get()), (presentation, presentation));
}

/// SNAPSHOT's children laid out at PRESENTATION are CHILDREN, each parented to the root.
fn assert_children(engine: &mut romacs_layout::LayoutEngine, snapshot: &FrameSnapshot, presentation: u64, children: &[u64]) {
    let (frames, _) = engine.layout_children(snapshot, presentation, None).unwrap();
    let ids: Vec<_> = frames.iter().map(|f| (f.frame_placement.frame().get(), f.frame_placement.parent())).collect();
    let want: Vec<_> = children.iter().map(|&id| (id, Some(DisplayFrameId::new(snapshot.id)))).collect();
    assert_eq!(ids, want);
}

#[test]
fn alternating_roots_keep_their_own_ids_and_children() {
    let mut engine = romacs_layout::LayoutEngine::new().unwrap();
    // Child 1 is any frame but its root: the first frame's id is no root's.
    let a = root(7, 11, vec![child(1, 12)]);
    let b = root(9, 21, vec![child(3, 22)]);
    let (first, _) = engine.layout_frame(&a, 1, None).unwrap();
    assert_root(&first, 7, 1);
    assert_children(&mut engine, &a, 1, &[1]);
    // The same root again is retained, restamped at the new presentation.
    let (retained, _) = engine.layout_frame(&Rc::clone(&a), 2, None).unwrap();
    assert_eq!(retained.layout_identity, first.layout_identity, "an unchanged root is retained");
    assert_root(&retained, 7, 2);
    // Point moved: the retained windows with their cursors placed anew.
    let mut moved = (*a).clone();
    moved.windows[0].snapshot.point_byte = 4;
    let (moved, _) = engine.layout_frame(&Rc::new(moved), 3, None).unwrap();
    assert_root(&moved, 7, 3);
    // Another root is laid out anew, never as the last root's retained frame.
    let (other, _) = engine.layout_frame(&b, 4, None).unwrap();
    assert_root(&other, 9, 4);
    assert_ne!(other.layout_identity, first.layout_identity);
    assert_children(&mut engine, &b, 4, &[3]);
    let (back, _) = engine.layout_frame(&a, 5, None).unwrap();
    assert_root(&back, 7, 5);
    assert_children(&mut engine, &a, 5, &[1]);
}

#[test]
fn a_child_with_its_roots_id_or_a_root_without_one_is_refused() {
    let mut engine = romacs_layout::LayoutEngine::new().unwrap();
    assert!(engine.layout_children(&root(7, 11, vec![child(7, 12)]), 1, None).is_err());
    assert!(engine.layout_frame(&root(0, 11, vec![]), 1, None).is_err());
}
