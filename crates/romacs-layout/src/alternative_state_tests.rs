use super::*;
use romacs_layout_input::{
    Decor, FontAlternativeState, FontSelectionState, FrameChrome, PlacedWindowSnapshot,
};

#[test]
fn alternative_snapshot_skipped_round_trip_reaches_retained_resolver() {
    let mut engine = LayoutEngine::new().unwrap();
    let mut snapshot = FrameSnapshot { id: 1,
        font_selection: FontSelectionState::default(),
        font_alternatives: FontAlternativeState::default(), fontsets: std::sync::Arc::default(), no_font: NoFont::default(),
        background_alpha: 1.0,
        width: 400,
        height: 300,
        children: vec![], tab_bar: None, chrome: FrameChrome::default(), pane_headers: None, windows: vec![PlacedWindowSnapshot {
            buffer_id: None,
            x: 0,
            y: 0,
            snapshot: WindowSnapshot {
                width: 400,
                height: 300,
                text: TextSlice { utf8: "A".into(), face_runs: vec![], raw: vec![], extends: vec![] },
                ..metrics_snapshot(&Face {
                    foreground: [255; 3], background: [0; 3], family: "monospace".into(),
                    pixel_size: 16.0, weight: 400, italic: false, width: 5, decor: Decor::default(),
                })
            },
        }],
    };
    engine.layout_frame(&std::rc::Rc::new(snapshot.clone()), 1, None).unwrap();
    let before = snapshot.clone();
    snapshot
        .font_alternatives
        .set_family_alist(vec![vec!["missing".into(), "monospace".into()]]);
    snapshot.font_alternatives.set_family_alist(vec![]);
    assert_eq!(
        snapshot.font_alternatives.family_alist(),
        before.font_alternatives.family_alist()
    );
    assert_ne!(
        snapshot.font_alternatives.revision(),
        before.font_alternatives.revision()
    );
    engine.layout_frame(&std::rc::Rc::new(snapshot.clone()), 2, None).unwrap();
    assert_eq!(
        engine.store.fonts().alternative_state(),
        &snapshot.font_alternatives,
        "LAYOUT_ADOPTS_ALTERNATIVE_REVISION_ON_SKIPPED_ROUND_TRIP"
    );
    assert_eq!(
        before.font_alternatives.revision(),
        0,
        "previous snapshot is immutable"
    );
}
